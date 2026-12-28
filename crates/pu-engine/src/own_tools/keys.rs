//! Where the values of secrets are (HAND-5.9): in the store that the person's
//! system has. Only a Linux computer that never had one keeps them in a file
//! ([`file`]). `tools.json` has a random ID for each, and nothing of the value.
//!
//! An agent can change `tools.json`. So a value has beside it, in the store,
//! which secret of which tool it is, and what that tool ran when it was given.
//! It is no use for anything else.

pub(super) mod file;
#[cfg(all(target_os = "linux", not(test)))]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read as _;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::protocol::own_tools::{Secrets, digest};
use pu_core::protocol::{OwnTool, Runs, Secret, SignIn};
use serde::{Deserialize, Serialize};

use super::store::{self, Kept, SignedIn, Waiting};
use super::{OwnTools, Refusal, failed, key, lock, refused};

/// The code of a refusal because the store can't be used.
const SHUT: &str = "KEYS_SHUT";

/// How long the store may take for one entry. It asks the person nothing, so
/// it is quick.
const WITHIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// How many calls to the store go on at once. One that never comes back keeps
/// its place, so that no more than these ever hang.
const AT_ONCE: usize = 4;

/// How often the move out of `secrets.json` is tried.
const TRIED_EVERY: Duration = Duration::from_secs(60);

/// The system's store, as this build of PurePoint may use it. Its calls may
/// block, and never put a dialog in front of the person.
pub(crate) trait Vault: Send + Sync {
    /// Tells its entries in `tools.json` from another build's.
    fn name(&self) -> &'static str;

    /// Whether what an earlier version kept in `secrets.json` goes here.
    fn takes_over(&self) -> bool;

    /// What the person should know of where their keys go, on each tool's page.
    /// Of their sign-in, on that of a tool that has no keys.
    fn about(&self, _of: &What) -> Option<&'static str> {
        None
    }

    /// Why this build can keep nothing here, whatever the person does.
    fn never_keeps(&self) -> Option<Shut> {
        None
    }

    /// Whether [`file::File`] takes its place on a computer that never had it.
    fn has_stand_in(&self) -> bool {
        false
    }

    fn read(&self, id: &str) -> Result<Vec<u8>, Shut>;
    fn write(&self, id: &str, what: &[u8]) -> Result<(), Shut>;
    /// One that isn't there is gone too.
    fn remove(&self, id: &str) -> Result<(), Shut>;

    /// Whether a new process of PurePoint's reads each of these, by its ID
    /// and [`digest`].
    fn reads_back(&self, all: &[(String, String)]) -> Result<(), Shut> {
        ask_a_new_process(all)
    }
}

/// Whether this is a released PurePoint. Another one keeps its own entries, and
/// leaves `secrets.json` alone.
#[cfg(any(all(target_os = "linux", not(test)), windows))]
const RELEASED: bool = pu_core::IS_RELEASED;

/// On each tool's page of a build that isn't released.
#[cfg(any(all(target_os = "linux", not(test)), target_os = "macos", windows))]
const ABOUT_DEVELOPMENT: &str = "This is a development build of PurePoint. It keeps its own keys: type this one once, and later builds have it too. The released app's keys stay as they are.";
#[cfg(any(all(target_os = "linux", not(test)), target_os = "macos", windows))]
const ABOUT_DEVELOPMENT_SIGN_IN: &str = "This is a development build of PurePoint. It keeps its own sign-ins: sign in once, and later builds have it too. The released app's sign-ins stay as they are.";

/// What a build that isn't released says of where it keeps things.
#[cfg(any(all(target_os = "linux", not(test)), target_os = "macos", windows))]
fn about_development(of: &What) -> &'static str {
    match of {
        What::SignIn => ABOUT_DEVELOPMENT_SIGN_IN,
        _ => ABOUT_DEVELOPMENT,
    }
}

#[cfg(not(any(target_os = "linux", windows, test)))]
const ABOUT_UNSIGNED: &str =
    "This build of PurePoint isn't signed, so it can't keep keys. Use a command instead.";

/// The argument that makes `pu-engine` read entries back, as `ask_a_new_process`
/// has it.
pub const READ_BACK: &str = "read-keys-back";

fn too_long() -> Shut {
    Shut::Other("it took too long".into())
}

/// Have another `pu-engine` say whether it reads each of `all`. It says no
/// value.
fn ask_a_new_process(all: &[(String, String)]) -> Result<(), Shut> {
    let cannot = |error: std::io::Error| Shut::Other(format!("it couldn't be read back: {error}"));
    let program = std::env::current_exe().map_err(cannot)?;
    let mut child = pu_core::process::command(program)
        .arg(READ_BACK)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(cannot)?;
    let until = std::time::Instant::now() + WITHIN * (all.len() as u32 + 1);
    let mut ask = || -> std::io::Result<Result<(), Shut>> {
        let input = child.stdin.take();
        serde_json::to_writer(input.expect("piped"), all)?;
        // What it says fits into the pipe.
        while child.try_wait()?.is_none() {
            if std::time::Instant::now() >= until {
                return Ok(Err(too_long()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut said = Vec::new();
        let output = child.stdout.take();
        output.expect("piped").read_to_end(&mut said)?;
        Ok(serde_json::from_slice(&said)?)
    };
    let said = ask().unwrap_or_else(|error| Err(cannot(error)));
    // Does nothing once it has ended.
    let _ = child.kill();
    let _ = child.wait();
    said
}

/// What the other `pu-engine` does.
pub fn read_back() {
    let read = || -> Result<(), Shut> {
        let all: Vec<(String, String)> = serde_json::from_reader(std::io::stdin())
            .map_err(|error| Shut::Other(error.to_string()))?;
        let vault = store_of_this_computer();
        for (id, is) in all {
            let vault = Arc::clone(&vault);
            let (tell, told) = std::sync::mpsc::channel();
            // One that hangs ends with this process.
            std::thread::spawn(move || tell.send(vault.read(&id)));
            let read = told.recv_timeout(WITHIN).map_err(|_| too_long())??;
            if digest_of(&read) != is {
                return Err(Shut::TypeAgain);
            }
        }
        Ok(())
    };
    let _ = serde_json::to_writer(std::io::stdout(), &read());
}

/// Why a value can't be had, or kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Shut {
    /// The person has to unlock it. That is enough.
    Locked,
    /// There is a store only while somebody is logged in.
    NobodyLoggedIn,
    /// The person is logged in, but this daemon was started outside of that:
    /// macOS shows it a locked keychain that nobody can unlock.
    Elsewhere,
    /// This build may not use it.
    Unsigned,
    /// This system has none that runs.
    NoStore,
    /// It is open, and asks the person about each program all the same.
    Asks,
    /// It is gone, or somebody else wrote over it, or it was for something
    /// else. The person can only type it again.
    TypeAgain,
    Other(String),
}

/// What of a tool can't be had, or kept.
pub(crate) enum What {
    /// A command could fetch these too.
    Values(Vec<String>),
    /// Of these, one at least is part of an address, which no command fetches.
    OfAnAddress(Vec<String>),
    SignIn,
}

impl What {
    pub fn of(tool: &OwnTool, names: impl IntoIterator<Item = String>) -> Self {
        let names: Vec<_> = names.into_iter().collect();
        match names.iter().all(|name| tool.may_fetch(name)) {
            true => Self::Values(names),
            false => Self::OfAnAddress(names),
        }
    }
}

/// `text`, which may be another program's, with a full stop.
pub(super) fn sentence(mut text: String) -> String {
    text.truncate(text.trim_end().len());
    if !text.ends_with(['.', '!', '?', '…', ':']) {
        text.push('.');
    }
    text
}

impl Shut {
    /// What is wrong with `what`, and what the person can do.
    pub(super) fn says(&self, what: &What) -> String {
        let can_fetch = matches!(what, What::Values(_));
        let (names, many) = match what {
            What::Values(names) | What::OfAnAddress(names) => {
                (names.join(" and "), names.len() > 1)
            }
            What::SignIn => ("the sign-in".to_owned(), false),
        };
        let (is, has, it) = match many {
            true => ("are", "have", "them"),
            false => ("is", "has", "it"),
        };
        let or = |else_: &str| match can_fetch {
            true => else_.to_owned(),
            false => String::new(),
        };
        match self {
            Self::Locked => format!(
                "{names} {is} out of reach, because {STORE} {IS_LOCKED}. Unlock it, then try again. Nothing saved there is lost."
            ),
            Self::NobodyLoggedIn => format!(
                "{names} {is} out of reach, because nobody is logged in at this computer. Log in there{}.",
                or(&format!(", or have a command fetch {it}{HOW}"))
            ),
            // Opening the app isn't enough: it goes on with the daemon that runs.
            Self::Elsewhere => {
                let computer = crate::engine::computer_name();
                format!(
                    "PurePoint on {computer} was started over SSH, so it can't reach {names} in the keychain. {} `pu daemon stop` there and open the app on {computer}. That ends the agents running now.",
                    match can_fetch {
                        true => format!("Fetch {it} with a command, or run"),
                        false => "Run".into(),
                    }
                )
            }
            Self::Unsigned => {
                let isnt = "This build of PurePoint isn't signed, so it can't keep";
                match can_fetch {
                    true => format!("{isnt} keys. Fetch {names} with a command."),
                    false => format!("{isnt} {names}."),
                }
            }
            Self::NoStore => format!(
                "{names} can't be kept, because this computer has no keyring that runs. {}",
                match can_fetch {
                    true => format!("Have a command fetch {it}: `pu tool fetch`."),
                    false => "It needs one, such as GNOME Keyring or KWallet.".into(),
                }
            ),
            Self::Asks => format!(
                "{STORE} would ask you before it gives or takes {names}, and PurePoint doesn't let it: agents would wait{}.",
                or(&format!(". Have a command fetch {it}{HOW}"))
            ),
            Self::TypeAgain => format!(
                "{names} {has} to be typed again: what was saved was changed or removed outside PurePoint."
            ),
            Self::Other(why) => sentence(format!("{STORE} doesn't give or take {names}: {why}")),
        }
    }
}

#[cfg(target_os = "macos")]
const STORE: &str = "your Mac's login keychain";
#[cfg(windows)]
const STORE: &str = "Windows' Credential Manager";
#[cfg(not(any(target_os = "macos", windows)))]
const STORE: &str = "your keyring";

/// What the person has to mend: on Linux it is a service, which may not run.
#[cfg(not(target_os = "linux"))]
const IS_LOCKED: &str = "is locked";
#[cfg(target_os = "linux")]
const IS_LOCKED: &str = "is locked or isn't running";

/// Where the person sets that command.
#[cfg(target_os = "macos")]
const HOW: &str = ", which you choose on the tool's page in the app";
#[cfg(not(target_os = "macos"))]
const HOW: &str = ": `pu tool fetch`";

/// Where nothing can be kept, and why.
#[cfg(not(any(target_os = "linux", windows, test)))]
struct Nothing(Shut);

#[cfg(not(any(target_os = "linux", windows, test)))]
impl Vault for Nothing {
    fn name(&self) -> &'static str {
        "none"
    }

    fn takes_over(&self) -> bool {
        // What a released version kept is not for a build of somebody's own.
        self.0 != Shut::Unsigned
    }

    fn about(&self, of: &What) -> Option<&'static str> {
        let about = match of {
            What::SignIn => "This build of PurePoint isn't signed, so it can't keep sign-ins.",
            What::OfAnAddress(_) => "This build of PurePoint isn't signed, so it can't keep keys.",
            What::Values(_) => ABOUT_UNSIGNED,
        };
        (self.0 == Shut::Unsigned).then_some(about)
    }

    fn never_keeps(&self) -> Option<Shut> {
        Some(self.0.clone()).filter(|why| *why == Shut::Unsigned)
    }

    fn read(&self, _: &str) -> Result<Vec<u8>, Shut> {
        Err(self.0.clone())
    }

    fn write(&self, _: &str, _: &[u8]) -> Result<(), Shut> {
        Err(self.0.clone())
    }

    fn remove(&self, _: &str) -> Result<(), Shut> {
        Err(self.0.clone())
    }
}

/// Ends this process as a power cut would, for the test that has it do so
/// `after` this step of the move.
#[cfg(feature = "test-support")]
fn may_die(after: &str) {
    if std::env::var_os("PU_TEST_DIES_AFTER").is_some_and(|it| it == after) {
        #[cfg(unix)]
        // SAFETY: it only signals this process, which doesn't come back.
        unsafe {
            libc::kill(libc::getpid(), libc::SIGKILL);
        }
        // On a Mac it can go on for a moment, and nothing more may happen.
        #[cfg(unix)]
        loop {
            std::thread::park();
        }
        #[cfg(not(unix))]
        std::process::abort();
    }
}

#[cfg(not(feature = "test-support"))]
fn may_die(_after: &str) {}

/// The store that a test chose for a daemon of its own.
#[cfg(all(feature = "test-support", not(test)))]
fn store_for_a_test() -> Option<Arc<dyn Vault>> {
    match std::env::var("PU_TEST_KEYS").ok()?.as_str() {
        // A computer that never had a store: a file stands in for it.
        "file" => Some(Arc::new(Memory {
            shut: Mutex::new(Some(Shut::NoStore)),
            has_stand_in: AtomicBool::new(true),
            ..Memory::default()
        })),
        // As a released build has it. Only on a computer that is thrown away
        // afterwards: nobody's own keychain is for tests.
        #[cfg(target_os = "macos")]
        "keychain" if std::env::var_os("GITHUB_ACTIONS").is_some() => Some(mac::released()),
        other => panic!("no keys are kept in {other:?}"),
    }
}

/// The store that this build of PurePoint may use here.
pub(crate) fn store_of_this_computer() -> Arc<dyn Vault> {
    #[cfg(all(feature = "test-support", not(test)))]
    if let Some(store) = store_for_a_test() {
        return store;
    }
    #[cfg(test)]
    return Arc::new(Memory::default());
    #[cfg(all(target_os = "linux", not(test)))]
    return Arc::new(linux::Keyring);
    #[cfg(all(windows, not(test)))]
    return Arc::new(windows::Credentials);
    #[cfg(all(target_os = "macos", not(test)))]
    return mac::of_this_build();
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows, test)))]
    Arc::new(Nothing(Shut::NoStore))
}

/// What one build of PurePoint keeps for an entry. Without a value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Held {
    /// The ID of each secret, by its name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<HeldSignIn>,
}

impl Held {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.sign_in.is_none()
    }

    pub fn ids(&self) -> impl Iterator<Item = &String> {
        self.values
            .values()
            .chain(self.sign_in.as_ref().map(|it| &it.kept_as))
    }

    fn ids_mut(&mut self) -> impl Iterator<Item = &mut String> {
        let sign_in = self.sign_in.as_mut().map(|it| &mut it.kept_as);
        self.values.values_mut().chain(sign_in)
    }
}

/// What can be said of a sign-in without reading it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct HeldSignIn {
    /// Tells it from the entry's earlier and later ones, also once renewed.
    pub id: String,
    pub kept_as: String,
    pub is: SignIn,
}

/// A value as it is in the store.
#[derive(Serialize, Deserialize)]
pub(super) struct Item {
    /// [`purpose`] or [`purpose_of_sign_in`].
    pub is_for: String,
    pub value: Secret,
}

impl Item {
    fn packed(is_for: String, value: Secret) -> Vec<u8> {
        serde_json::to_vec(&Self { is_for, value }).unwrap_or_default()
    }
}

/// Names the secret `name` of `tool`, for what that runs, just as it is.
pub(super) fn purpose(tool: &OwnTool, name: &str) -> String {
    digest(&serde_json::json!([key(&tool.name), name, tool.runs]).to_string())
}

/// Names the sign-in of the tool `name` at `place`.
pub(super) fn purpose_of_sign_in(name: &str, place: &str) -> String {
    digest(&serde_json::json!([key(name), place]).to_string())
}

/// The store, from where nothing may block.
#[derive(Clone)]
pub(super) struct Keys {
    vault: Arc<dyn Vault>,
    /// What stands in for it, where that may be.
    file: Option<Arc<file::File>>,
    /// It does.
    uses_file: Arc<AtomicBool>,
    /// Why what it has isn't in the store that there is by now.
    stays: Arc<Mutex<Option<Shut>>>,
    /// There was a store here once, so none is one that doesn't run just now.
    had_store: Arc<AtomicBool>,
    places: Arc<tokio::sync::Semaphore>,
    /// The IDs that are being written, also when nobody waits for that any
    /// more.
    written: Arc<Mutex<BTreeSet<String>>>,
}

/// An ID is among `written` until this is dropped.
struct Writes(Arc<Mutex<BTreeSet<String>>>, String);

impl Drop for Writes {
    fn drop(&mut self) {
        lock(&self.0).remove(&self.1);
    }
}

impl Keys {
    pub fn new(vault: Arc<dyn Vault>, dir: Option<&Path>) -> Self {
        let dir = dir.filter(|_| vault.has_stand_in());
        Self {
            vault,
            file: dir.map(|dir| Arc::new(file::File::new(dir.to_owned()))),
            uses_file: Arc::default(),
            stays: Arc::default(),
            had_store: Arc::default(),
            places: Arc::new(tokio::sync::Semaphore::new(AT_ONCE)),
            written: Arc::default(),
        }
    }

    /// The one that counts here now.
    pub fn vault(&self) -> Arc<dyn Vault> {
        match &self.file {
            Some(file) if self.uses_file.load(Relaxed) => Arc::clone(file) as _,
            _ => Arc::clone(&self.vault),
        }
    }

    /// Go by what `store` has, as it was just opened.
    pub fn follow(&self, store: &mut store::Store) {
        if self.file.is_some() {
            self.had_store.store(store.had_store(), Relaxed);
            self.use_file(store, store.has_keys_in(file::NAME));
        }
    }

    fn use_file(&self, store: &mut store::Store, uses: bool) {
        self.uses_file.store(uses, Relaxed);
        store.use_vault(self.vault().name());
    }

    async fn with<T: Send + 'static>(
        &self,
        within: Duration,
        work: impl FnOnce(&dyn Vault) -> Result<T, Shut> + Send + 'static,
    ) -> Result<T, Shut> {
        let done = self.with_vault(self.vault(), within, work).await;
        done.map_err(|why| match why {
            Shut::NoStore if self.had_store.load(Relaxed) => Shut::Locked,
            why => why,
        })
    }

    async fn with_vault<T: Send + 'static>(
        &self,
        vault: Arc<dyn Vault>,
        within: Duration,
        work: impl FnOnce(&dyn Vault) -> Result<T, Shut> + Send + 'static,
    ) -> Result<T, Shut> {
        let work = async {
            let place = Arc::clone(&self.places).acquire_owned().await;
            let work = tokio::task::spawn_blocking(move || {
                let _place = place;
                work(&*vault)
            });
            let failed = |_| Shut::Other("it failed".into());
            work.await.map_err(failed)?
        };
        let done = tokio::time::timeout(within, work).await;
        done.unwrap_or_else(|_| Err(too_long()))
    }

    /// What has this ID, unless it is gone or nothing of PurePoint's.
    pub async fn read(&self, id: String) -> Result<Option<Item>, Shut> {
        let read = self.with(WITHIN, move |vault| vault.read(&id)).await;
        match read {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(Shut::TypeAgain) => Ok(None),
            Err(shut) => Err(shut),
        }
    }

    /// The same for each of `ids`, by its name.
    pub async fn read_all(
        &self,
        ids: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, Item>, Shut> {
        let mut all = BTreeMap::new();
        for (name, id) in ids {
            if let Some(item) = self.read(id.clone()).await? {
                all.insert(name.clone(), item);
            }
        }
        Ok(all)
    }

    /// The values of `tool` with these IDs, and the names of those that have
    /// to be typed again.
    pub async fn values(
        &self,
        tool: &OwnTool,
        ids: &BTreeMap<String, String>,
    ) -> Result<(Secrets, Vec<String>), Shut> {
        let mut read = self.read_all(ids).await?;
        read.retain(|name, item| item.is_for == purpose(tool, name));
        let again = ids.keys().filter(|name| !read.contains_key(*name));
        let again = again.cloned().collect();
        let values = read.into_iter().map(|(name, item)| (name, item.value));
        Ok((values.collect(), again))
    }

    /// Whether it can be used now. Asked before IDs are noted: each try would
    /// otherwise leave some behind.
    pub async fn opens(&self) -> Result<(), Shut> {
        self.read("none".into()).await.map(drop)
    }

    /// Keep these, by their IDs.
    pub async fn write(&self, all: Vec<(String, Vec<u8>)>) -> Result<(), Shut> {
        for (id, bytes) in all {
            self.write_to(self.vault(), id, bytes).await?;
            may_die("writing one");
        }
        Ok(())
    }

    async fn write_to(&self, to: Arc<dyn Vault>, id: String, bytes: Vec<u8>) -> Result<(), Shut> {
        lock(&self.written).insert(id.clone());
        let writes = Writes(Arc::clone(&self.written), id);
        let write = move |vault: &dyn Vault| vault.write(&writes.1, &bytes);
        self.with_vault(to, WITHIN, write).await
    }

    pub async fn reads_back(&self, all: Vec<(String, String)>) -> Result<(), Shut> {
        // It has a limit of its own, so that no process stays.
        let within = WITHIN * (all.len() as u32 + 2);
        self.with(within, move |vault| vault.reads_back(&all)).await
    }

    /// Forget what has these IDs. Those that it couldn't, or that are written
    /// still.
    async fn remove_from(&self, vault: &Arc<dyn Vault>, ids: Vec<String>) -> Vec<String> {
        let mut stay = Vec::new();
        let mut ids = ids.into_iter();
        for id in ids.by_ref() {
            if lock(&self.written).contains(&id) {
                stay.push(id);
                continue;
            }
            let gone = id.clone();
            let remove = move |vault: &dyn Vault| vault.remove(&gone);
            let removed = self.with_vault(Arc::clone(vault), WITHIN, remove).await;
            if let Err(why) = removed {
                stay.push(id);
                if why == too_long() {
                    break;
                }
            }
        }
        stay.extend(ids);
        stay
    }
}

/// Why something waits in `secrets.json`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Stuck {
    /// By [`key`] of its tool.
    tools: HashMap<String, Shut>,
    /// What is wrong with that file. All that it has may be in the store.
    file: Option<String>,
}

pub(super) fn new_id() -> String {
    crate::engine_state::new_id("ky")
}

impl OwnTools {
    /// Why what `name` had in `secrets.json` isn't in the store.
    pub(super) fn why_waits(&self, name: &str) -> Shut {
        let why = lock(&self.stuck).tools.get(&key(name)).cloned();
        why.unwrap_or_else(|| Shut::Other("it was not tried yet".into()))
    }

    /// Keep `kept` with the values `given`, in place of `before`. What that has
    /// a value of stays, as far as it is still used and not `fetched` now.
    pub(super) async fn put_with(
        &self,
        mut kept: Kept,
        given: Secrets,
        before: Option<Kept>,
        fetched: Option<&str>,
    ) -> Result<(), Refusal> {
        let vault = self.keys.vault().name();
        let uses = kept.tool.uses();
        let change = before.as_ref().map(|it| it.name().to_owned());
        let tool = kept.tool.clone();
        let runs_other = before.as_ref().is_some_and(|it| it.tool.runs != tool.runs);
        let is_renamed = change.as_ref().is_some_and(|it| key(it) != key(&tool.name));
        let (mut held, waits, others) = match &change {
            Some(change) => self.store(|store| {
                let others = store.others_wait();
                (store.held(change), store.waits(change), others)
            })?,
            None => Default::default(),
        };
        // The values of the released build are for that name and those runs.
        let others = others
            || !self.keys.vault().takes_over()
                && before.iter().any(|it| it.keys.keys().any(|of| of != vault));
        // A tool that has nothing to keep can change all the same.
        let keeps = before.as_ref().is_some_and(|it| {
            !it.tool.uses().is_empty() || matches!(it.tool.runs, Runs::Web { .. })
        });
        if others && keeps && (runs_other || is_renamed) {
            return Err(Box::new(refused(
                SHUT,
                "the released PurePoint keeps keys for your tools too, by their names and for what they run. Change those of this one there",
            )));
        }
        // A value takes the place of a command. But the commands are every
        // build's, and the values of this one may be its own.
        if self.keys.vault().takes_over() {
            kept.fetched.retain(|name, _| !given.contains_key(name));
        }
        kept.fetched.retain(|name, _| tool.may_fetch(name));
        held.values.retain(|name, _| {
            uses.contains(name) && !given.contains_key(name) && fetched != Some(name)
        });
        let shut = |why: &Shut, what: &What| Box::new(refused(SHUT, why.says(what)));

        // A sign-in is good for one address. A new value may be another one.
        let is_same = before.as_ref().is_some_and(|before| {
            store::is_same_place(&before.tool, &tool)
                && !given.keys().any(|name| tool.is_in_address(name))
        });
        held.sign_in = held.sign_in.filter(|_| is_same);

        let mut all = given;
        let mut writes = Vec::new();
        if let Some(before) = before.as_ref().filter(|_| runs_other || is_renamed) {
            // Given for something else: with this, the person says that it is
            // for this too.
            let left = waits
                .values
                .into_iter()
                .filter(|it| uses.contains(it) && !all.contains_key(it) && fetched != Some(it));
            let left: Vec<_> = left.collect();
            if runs_other && !left.is_empty() {
                let why = self.why_waits(before.name());
                return Err(shut(&why, &What::of(&tool, left)));
            }
            let what = What::of(&tool, held.values.keys().cloned());
            let read = self.keys.read_all(&held.values).await;
            for (name, item) in read.map_err(|why| shut(&why, &what))? {
                // Any other stays as it is, and no use: this may be the way
                // back to what it was given for.
                if item.is_for != purpose(&tool, &name)
                    && item.is_for == purpose(&before.tool, &name)
                {
                    all.insert(name, item.value);
                }
            }
        }
        for (name, value) in &all {
            let id = new_id();
            writes.push((
                id.clone(),
                Item::packed(purpose(&tool, name), value.clone()),
            ));
            held.values.insert(name.clone(), id);
        }
        let mut what = What::of(&tool, all.into_keys());
        if is_renamed && let Some(mut sign_in) = held.sign_in.take() {
            let was = change.as_deref().unwrap_or_default();
            let read = self.signed_in(was, Some(&sign_in.id), None).await;
            let read = read.map_err(|why| shut(&why, &What::SignIn))?;
            // One that can't be used stays as it is, like the values above.
            if let Some(it) = read {
                sign_in.kept_as = new_id();
                writes.push(packed_sign_in(&sign_in.kept_as, &tool.name, &it));
                if matches!(&what, What::Values(names) if names.is_empty()) {
                    what = What::SignIn;
                }
            }
            held.sign_in = Some(sign_in);
        }

        let ids: Vec<_> = writes.iter().map(|(id, _)| id.clone()).collect();
        if !ids.is_empty() {
            self.keys.opens().await.map_err(|why| shut(&why, &what))?;
        }
        self.will_write(&tool.name, ids)?;
        if let Err(why) = self.keys.write(writes).await {
            self.sweep().await;
            return Err(shut(&why, &what));
        }
        match held.is_empty() {
            true => kept.keys.remove(vault),
            false => kept.keys.insert(vault.to_owned(), held),
        };
        let put = |store: &mut store::Store| {
            store.put(Some(kept), change.as_deref())?;
            fetched.map_or(Ok(()), |secret| store.forget_waiting(&tool.name, secret))
        };
        self.store(put)?.map_err(|error| Box::new(failed(error)))?;
        self.sweep().await;
        Ok(())
    }

    /// Clear up after an earlier run, move in what an earlier version kept as
    /// soon as the store takes it, and keep what it didn't take before. No tool
    /// has to be started for that, and PurePoint doesn't have to be restarted.
    pub(crate) fn settle_keys(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        let unsettled = Arc::clone(&self.unsettled);
        let closing = self.tasks.closing.clone();
        let settle = async move {
            loop {
                let Some(tools) = me.upgrade() else { return };
                tools.save_unsaved().await;
                {
                    let _turn = tools.changing.lock().await;
                    tools.move_in().await;
                    tools.sweep().await;
                }
                let rest = tools.store(|store| {
                    !store.settle_list() || store.has_old() || !store.left().is_empty()
                });
                let rest = rest.unwrap_or(true)
                    || !lock(&tools.unsaved).is_empty()
                    || tools.keys.uses_file.load(Relaxed);
                drop(tools);
                match rest {
                    true => tokio::time::sleep(TRIED_EVERY).await,
                    false => unsettled.notified().await,
                }
            }
        };
        self.tasks
            .tracker
            .spawn(async move { closing.run_until_cancelled(settle).await });
    }

    pub(super) fn will_write(&self, name: &str, ids: Vec<String>) -> Result<(), Refusal> {
        if ids.is_empty() {
            return Ok(());
        }
        // Whoever wants these may give up before they are used.
        self.unsettled.notify_one();
        let noted = self.store(|store| store.will_write(name, ids))?;
        noted.map_err(|error| Box::new(failed(error)))
    }

    /// Take what nothing uses out of the store. What it can't is tried again
    /// the next time. For whoever holds `changing`.
    pub(super) async fn sweep(&self) {
        let vault = self.keys.vault();
        if !self.sweep_in(&vault).await {
            self.unsettled.notify_one();
        }
    }

    /// The same in `vault`. Whether nothing is left there, for all that is
    /// known.
    async fn sweep_in(&self, vault: &Arc<dyn Vault>) -> bool {
        let left = self.store(|store| (store.settle_list(), store.left_in(vault.name())));
        let (is_sure, mut left) = left.unwrap_or_default();
        if left.is_empty() {
            return is_sure;
        }
        let stays = self.keys.remove_from(vault, left.clone()).await;
        left.retain(|id| !stays.contains(id));
        if let Ok(Err(error)) = self.store(|store| store.are_gone(vault.name(), &left)) {
            tracing::warn!(%error, "could not note which old keys are gone");
        }
        stays.is_empty()
    }

    /// Settle which store counts here. A file stands in for one only on a
    /// computer that never had it, and what that has moves as soon as there is
    /// one. For whoever holds `changing`.
    async fn choose_store(&self) {
        let keys = &self.keys;
        let Some(file) = &keys.file else { return };
        let has_file = self.store(|store| store.has_keys_in(file::NAME));
        let Ok(has_file) = has_file else { return };
        let had_store = keys.had_store.load(Relaxed);
        if had_store && !has_file {
            // What has moved, or was let go. Whatever else it has may be a
            // tool's that comes back.
            let vault: Arc<dyn Vault> = Arc::clone(file) as _;
            self.sweep_in(&vault).await;
            return;
        }
        let opens = |vault: &dyn Vault| match vault.read("none") {
            Ok(_) | Err(Shut::TypeAgain) => Ok(()),
            Err(shut) => Err(shut),
        };
        let opens = keys
            .with_vault(Arc::clone(&keys.vault), WITHIN, opens)
            .await;
        let (uses_file, is_there) = match opens {
            Ok(()) if has_file => {
                let why = self.move_up(file).await.err();
                let before = std::mem::replace(&mut *lock(&keys.stays), why.clone());
                if why.is_some() && why != before {
                    tracing::warn!(?why, "keys stay in a file for now");
                }
                (why.is_some(), why.is_none())
            }
            Ok(()) => (false, true),
            Err(_) if has_file => (true, false),
            Err(Shut::NoStore) => (true, false),
            // It may be there, or not.
            Err(Shut::Other(_)) => (false, false),
            Err(_) => (false, true),
        };
        let was = keys.uses_file.load(Relaxed);
        let chosen = self.store(|store| {
            if is_there {
                store.note_store()?;
                keys.had_store.store(true, Relaxed);
            }
            keys.use_file(store, uses_file);
            Ok::<_, std::io::Error>(())
        });
        if let Ok(Err(error)) = chosen {
            tracing::warn!(%error, "could not note which store has the tools' keys");
        }
        if was != uses_file {
            self.tell();
        }
    }

    /// Put all that `file` has into the store that is there now.
    async fn move_up(&self, file: &Arc<file::File>) -> Result<(), Shut> {
        let cannot = |_| Shut::Other("the tools' settings can't be read or kept".into());
        // Or each try would leave another copy there.
        if !self.store(store::Store::settle_list).map_err(cannot)? {
            return Err(Shut::Other("the tools' settings can't be kept".into()));
        }
        // What the last try left there.
        self.sweep_in(&self.keys.vault).await;
        let mut all = self.store(|store| store.keys_in(file::NAME));
        let all = all
            .as_mut()
            .map_err(|_| Shut::Other("the tools' settings can't be read".into()))?;
        let tools: Vec<_> = all.keys().cloned().collect();
        let (mut ids, mut writes) = (Vec::new(), Vec::new());
        for (of, held) in all.iter_mut() {
            for id in held.ids_mut() {
                let was = std::mem::replace(id, new_id());
                match file.read(&was) {
                    Ok(bytes) => writes.push((id.clone(), bytes)),
                    // It has to be typed again, there as here.
                    Err(Shut::TypeAgain) => {}
                    Err(why) => return Err(why),
                }
                ids.push((of.clone(), id.clone()));
            }
        }
        let vault = self.keys.vault.name();
        let noted = self.store(|store| {
            let mut ids = ids.into_iter();
            ids.try_for_each(|(of, id)| store.will_write_to(vault, &of, [id]))
        });
        noted
            .map_err(cannot)?
            .map_err(|error| Shut::Other(error.to_string()))?;
        let moved = async {
            for (id, bytes) in writes {
                let is = digest_of(&bytes);
                let to = || Arc::clone(&self.keys.vault);
                self.keys.write_to(to(), id.clone(), bytes).await?;
                let back = move |vault: &dyn Vault| vault.reads_back(&[(id, is)]);
                self.keys.with_vault(to(), WITHIN * 3, back).await?;
            }
            let all = std::mem::take(all);
            let moved = self.store(|store| {
                // First: with only this, the next start tries the rest again.
                store.note_store()?;
                self.keys.had_store.store(true, Relaxed);
                store.moved_up(file::NAME, vault, all)?;
                // At once, for whoever reads next.
                self.keys.use_file(store, false);
                Ok::<_, std::io::Error>(())
            });
            moved
                .map_err(cannot)?
                .map_err(|error| Shut::Other(error.to_string()))
        };
        let moved = moved.await;
        if moved.is_ok() {
            tools.iter().for_each(|of| self.is_mended(of));
            let from: Arc<dyn Vault> = Arc::clone(file) as _;
            self.sweep_in(&from).await;
        } else {
            self.sweep_in(&self.keys.vault).await;
        }
        moved
    }

    /// Put what an earlier version kept in `secrets.json` into the store, tool
    /// by tool, and take it out of that file once a new process has read it
    /// back. What fails stays there, and is tried again the next time. For
    /// whoever holds `changing`.
    pub(super) async fn move_in(&self) {
        self.choose_store().await;
        // Not while the list can't be kept: each try would leave another copy.
        let waiting =
            self.store(|store| (store.is_old() && store.settle_list()).then(|| store.waiting()));
        let Ok(Some(waiting)) = waiting else { return };
        let mut stuck = Stuck::default();
        match waiting {
            Err(error) => stuck.file = Some(error.to_string()),
            Ok(waiting) => {
                let mut shut = None;
                for one in waiting {
                    let of = key(one.kept.name());
                    if shut.is_none() {
                        shut = self.keys.opens().await.err();
                    }
                    let moved = match &shut {
                        Some(why) => Err(why.clone()),
                        None => self.moves_in(one).await,
                    };
                    match moved {
                        Ok(()) => self.is_mended(&of),
                        Err(why) => {
                            stuck.tools.insert(of, why);
                        }
                    }
                }
                self.sweep().await;
                if let Ok(Err(error)) = self.store(|store| store.forget_moved()) {
                    stuck.file = Some(error.to_string());
                }
                may_die("forgetting");
            }
        }
        let is_over = stuck == Stuck::default();
        let mut before = lock(&self.stuck);
        if *before == stuck && !is_over {
            return;
        }
        if !is_over {
            tracing::warn!(?stuck, "the tools' secrets stay in `secrets.json` for now");
        }
        *before = stuck;
        drop(before);
        self.tell();
    }

    async fn moves_in(&self, one: Waiting) -> Result<(), Shut> {
        let Waiting {
            kept,
            values,
            sign_in,
        } = one;
        let tool = &kept.tool;
        let (mut writes, mut held) = (Vec::new(), Held::default());
        for (name, value) in values {
            let id = new_id();
            writes.push((id.clone(), Item::packed(purpose(tool, &name), value)));
            held.values.insert(name, id);
        }
        if let Some(it) = sign_in {
            let kept_as = new_id();
            writes.push(packed_sign_in(&kept_as, &tool.name, &it));
            held.sign_in = Some(HeldSignIn {
                id: it.id,
                kept_as,
                is: super::sign_in::state(&it.credentials),
            });
        }
        let ids = writes.iter().map(|(id, _)| id.clone()).collect();
        let cannot = |_| Shut::Other("PurePoint's folder can't be written to".into());
        self.will_write(&tool.name, ids).map_err(cannot)?;
        may_die("noting");
        let digests = writes.iter();
        let digests = digests
            .map(|(id, it)| (id.clone(), digest_of(it)))
            .collect();
        self.keys.write(writes).await?;
        may_die("writing");
        let read = self.keys.reads_back(digests).await;
        read.map_err(|why| match why {
            // It is still in the file.
            Shut::TypeAgain => Shut::Other("a new process of PurePoint can't read it back".into()),
            why => why,
        })?;
        may_die("reading back");
        let moved = self.store(|store| store.moved(&tool.name, held));
        let moved = moved.map_err(|_| Shut::Other("the tools' settings can't be read".into()))?;
        moved.map_err(|error| Shut::Other(error.to_string()))?;
        may_die("naming");
        Ok(())
    }
}

fn digest_of(bytes: &[u8]) -> String {
    digest(&String::from_utf8_lossy(bytes))
}

/// The sign-in `it` of the tool `name`, as one value with this `id`.
pub(super) fn packed_sign_in(id: &str, name: &str, it: &SignedIn) -> (String, Vec<u8>) {
    let value = Secret::new(serde_json::to_string(it).unwrap_or_default());
    let is_for = purpose_of_sign_in(name, &it.place);
    (id.to_owned(), Item::packed(is_for, value))
}

/// Keeps values in memory, for tests.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub(crate) struct Memory {
    pub items: std::sync::Mutex<BTreeMap<String, Vec<u8>>>,
    pub shut: std::sync::Mutex<Option<Shut>>,
    /// Nobody but who wrote it can read it.
    pub alone: AtomicBool,
    /// How long it takes for each, in ms.
    pub takes: std::sync::atomic::AtomicU64,
    /// It takes nothing new.
    pub is_full: AtomicBool,
    /// It belongs to a build that isn't released.
    pub is_development: AtomicBool,
    /// A file may stand in for it.
    pub has_stand_in: AtomicBool,
}

#[cfg(any(test, feature = "test-support"))]
impl Memory {
    fn open(&self) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, Vec<u8>>>, Shut> {
        let takes = self.takes.load(Relaxed);
        std::thread::sleep(Duration::from_millis(takes));
        match &*self.shut.lock().unwrap() {
            Some(shut) => Err(shut.clone()),
            None => Ok(self.items.lock().unwrap()),
        }
    }

    #[cfg(all(test, unix))]
    pub fn says(&self) -> String {
        let items = self.items.lock().unwrap();
        let all = items.values().map(|it| String::from_utf8_lossy(it));
        all.collect::<Vec<_>>().join("\n")
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Vault for Memory {
    fn name(&self) -> &'static str {
        match self.takes_over() {
            true => "test",
            false => "test-development",
        }
    }

    fn takes_over(&self) -> bool {
        !self.is_development.load(Relaxed)
    }

    fn never_keeps(&self) -> Option<Shut> {
        let shut = self.shut.lock().unwrap().clone();
        shut.filter(|why| *why == Shut::Unsigned)
    }

    fn has_stand_in(&self) -> bool {
        self.has_stand_in.load(Relaxed)
    }

    fn read(&self, id: &str) -> Result<Vec<u8>, Shut> {
        self.open()?.get(id).cloned().ok_or(Shut::TypeAgain)
    }

    fn write(&self, id: &str, what: &[u8]) -> Result<(), Shut> {
        let mut items = self.open()?;
        if self.is_full.load(Relaxed) {
            return Err(Shut::Other("it is full".into()));
        }
        items.insert(id.to_owned(), what.to_owned());
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<(), Shut> {
        self.open()?.remove(id);
        Ok(())
    }

    fn reads_back(&self, all: &[(String, String)]) -> Result<(), Shut> {
        if self.alone.load(Relaxed) {
            return Err(Shut::TypeAgain);
        }
        for (id, is) in all {
            let read = self.read(id)?;
            if digest_of(&read) != *is {
                return Err(Shut::TypeAgain);
            }
        }
        Ok(())
    }
}
