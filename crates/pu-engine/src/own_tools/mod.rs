//! The person's own tools (TOOL-2, TOOL-3, TOOL-5): this daemon keeps them,
//! runs them for every chat, and passes on what they ask and answer.
//!
//! - An entry's server starts when a tool of it is first called, and is
//!   shared by all chats unless the entry says otherwise. It ends when it
//!   has had nothing to do for a while.
//! - What it offers is remembered, so opening a chat starts nothing.
//! - A call that was cut off is never made again: it may have been done.

#[cfg(target_os = "macos")]
mod app_store;
mod changeable;
mod clean;
mod computer;
mod fetch;
mod import;
pub(crate) mod person;
mod phones;
mod program;
mod server;
mod sign_in;
pub(crate) mod signed;
mod store;
#[cfg(unix)]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
mod thirdhand;
mod using;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use pu_core::protocol::own_tools::{RUN, Secrets, TIME_LIMIT, digest, fill, key};
use pu_core::protocol::{
    AddedBy, FoundTool, OwnTool, OwnToolCall, OwnToolInfo, OwnToolState, OwnToolset, PersonAnswer,
    PersonQuestion, Response, Runs, SignIn, SignInState,
};
use pu_core::roles::{Access, SaidOf, Trust};
use rmcp::model::{CallToolRequestParams, ElicitResult, ElicitationAction, ServerResult};
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::callers::{Callers, Refusal, Registered};
use crate::chat::{AgentChild, AgentStream, Containment, agent_command, spawn_contained};
use crate::engine::{Engine, LoginEnvironment};
use crate::principal::Principal;
pub use computer::Calling;
use fetch::Without;
pub(crate) use import::Harness;
use person::Asker;
use server::{Call, Changes, Failure, Next, Question, Server, Start};
pub(crate) use store::RoleApproval;
use store::{Blank, Fetched, Kept, Offer, Store};

/// How far a call is, on its way to whoever made it.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub progress: f64,
    pub total: Option<f64>,
    pub message: Option<String>,
    /// It asks the person in a window of its own now.
    pub window: Option<Window>,
}

/// A question that a tool puts to the person on the screen of its computer,
/// since it can't have PurePoint ask in the chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// Why not in the chat, in the tool's words.
    pub why: String,
    /// How long it stays open.
    pub seconds: u32,
}

/// One call tells the chat of this many windows, whoever counts them: the
/// daemon there may be another version, and a tool says what it likes.
pub(crate) const MOST_WINDOWS: usize = 16;

impl Window {
    /// None stays longer without an answer.
    const LONGEST: u64 = 10 * 60;

    pub(crate) fn new(why: String, seconds: u64) -> Self {
        let seconds = seconds.clamp(1, Self::LONGEST) as u32;
        Self { why, seconds }
    }
}

pub type Report<'a> = &'a mut (dyn FnMut(Update) + Send);

/// The code of an entry that isn't there.
pub const NOT_FOUND: &str = "TOOL_NOT_FOUND";
/// Why what an entry was a moment ago isn't run.
const CHANGED: &str = "it was changed just now: try again";
/// The code of an entry that can't be kept as it is.
pub const INVALID: &str = "TOOL_INVALID";

/// A shared server with nothing to do ends after this long.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// One of a single chat keeps something for it, and stays longer.
const IDLE_OF_CHAT: Duration = Duration::from_secs(2 * 60 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(30);
/// One that failed isn't started again for this long, however often it is
/// asked for.
const REST: Duration = Duration::from_secs(3);
/// One nobody calls, because its tools aren't known, is tried again after.
const TRY_AGAIN: Duration = Duration::from_secs(60);
/// The most calls of one entry at a time.
const MOST_CALLS: usize = 32;
/// How long the person has to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(60 * 60);
/// How long a catalog that hasn't changed is waited for.
const CATALOG_WAIT: Duration = Duration::from_secs(30);
/// The same for the list, which the apps wait for: they give up after 30 s.
const LIST_WAIT: Duration = Duration::from_secs(20);
const LIST_LOOK: Duration = Duration::from_secs(1);

pub struct OwnTools {
    /// Where it is kept, unless only in memory.
    dir: Option<PathBuf>,
    /// `None` while its files can't be read.
    store: Mutex<Option<Store>>,
    /// Running, or about to.
    copies: Mutex<HashMap<Whose, Arc<Copy>>>,
    /// What last went wrong with an entry, by [`key`].
    trouble: Mutex<HashMap<String, Trouble>>,
    /// Calls that wait for the person's answer.
    waiting: Mutex<HashMap<String, Waiting>>,
    /// The apps that agents use now.
    using: Mutex<using::Using>,
    signing_in: sign_in::Begun,
    /// Held while the sign-in of an entry is renewed, by [`key`].
    refreshing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Something in the catalog may be another.
    changed: watch::Sender<u64>,
    callers: Arc<Callers>,
    login_env: Arc<LoginEnvironment>,
    home: PathBuf,
    /// How to join thirdhand, where that has a socket.
    #[cfg(unix)]
    thirdhand: Option<thirdhand::Thirdhand>,
    looks: OnceLock<()>,
    tasks: Tasks,
    me: Weak<Self>,
}

/// What runs for them, so that none of it outlives this daemon.
#[derive(Clone, Default)]
struct Tasks {
    /// Each ends what it started before it completes.
    tracker: TaskTracker,
    closing: CancellationToken,
}

/// An entry's [`key`], and the chat when each has its own.
type Whose = (String, Option<String>);

/// One copy of a server: held while it starts, so that it starts once.
struct Copy {
    server: Arc<tokio::sync::Mutex<Option<Arc<Server>>>>,
    /// The chat it is for, which it stands for too.
    of: Option<Principal>,
    /// That chat can have questions that a phone answers with a signature.
    signs: bool,
    /// What to say of it. That `server` is held doesn't tell: whoever wants
    /// it holds it for a moment.
    now: Mutex<Now>,
}

#[derive(Default)]
enum Now {
    #[default]
    Nothing,
    Starts,
    Runs(Weak<Server>),
}

struct Trouble {
    failure: Failure,
    at: Instant,
}

/// A call that somebody has to answer something for.
struct Waiting {
    asked: Asked,
    /// What its server was told of the rules here.
    sent: Option<computer::Sent>,
    entry: String,
    /// What the entry was then.
    runs: Runs,
    chat: String,
    /// What its agent may do.
    access: Arc<Access>,
    since: Instant,
}

/// How a call goes on with the answer.
enum Asked {
    /// Its server, from before 2026-07-28, waits for it.
    Open(Box<Call>, oneshot::Sender<ElicitResult>),
    /// It is made again, the same.
    Again(Again),
}

struct Again {
    tool: String,
    arguments: serde_json::Map<String, Value>,
    /// What its server gave to know it by.
    state: Option<String>,
}

/// What a request goes on with that brings an answer.
struct GoesOn {
    sent: computer::Sent,
    /// Whether its server can tell that it isn't a new call. One that can't
    /// would use again what it has used.
    known: bool,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// The answer to a call that ended because the person allows less by now.
pub(crate) fn ended_by_the_person() -> Response {
    ended(computer::LOWERED)
}

/// The result of a call that ended here, for the agent.
pub(crate) fn ended(why: &str) -> Response {
    Response::OwnToolResult {
        result: clean::failed(why),
    }
}

/// What another program says, as one line that hides nothing.
pub(crate) fn one_line(said: &str) -> String {
    clean::line(said, 300)
}

fn refused(code: &str, why: impl Into<String>) -> Response {
    Response::error(code, why.into())
}

fn no_such(name: &str) -> Response {
    refused(NOT_FOUND, format!("there is no tool called `{name}` here"))
}

fn failed(error: std::io::Error) -> Response {
    refused("IO_ERROR", error.to_string())
}

fn open(dir: Option<&Path>) -> std::io::Result<Store> {
    dir.map_or_else(|| Ok(Store::in_memory()), |dir| Store::open(dir.to_owned()))
}

impl OwnTools {
    pub(crate) fn new(
        dir: Option<PathBuf>,
        callers: Arc<Callers>,
        login_env: Arc<LoginEnvironment>,
        home: PathBuf,
    ) -> Arc<Self> {
        #[cfg(unix)]
        let thirdhand = thirdhand::Thirdhand::here(&home);
        Self::joining(
            dir,
            callers,
            login_env,
            home,
            #[cfg(unix)]
            thirdhand,
        )
    }

    fn joining(
        dir: Option<PathBuf>,
        callers: Arc<Callers>,
        login_env: Arc<LoginEnvironment>,
        home: PathBuf,
        #[cfg(unix)] thirdhand: Option<thirdhand::Thirdhand>,
    ) -> Arc<Self> {
        let store = open(dir.as_deref())
            .inspect_err(|error| tracing::error!(%error, "the person's tools can't be read"));
        Arc::new_cyclic(|me| Self {
            dir,
            store: Mutex::new(store.ok()),
            copies: Mutex::default(),
            trouble: Mutex::default(),
            waiting: Mutex::default(),
            using: Mutex::default(),
            signing_in: sign_in::Begun::default(),
            refreshing: Mutex::default(),
            changed: watch::channel(0).0,
            callers,
            login_env,
            #[cfg(unix)]
            thirdhand,
            home,
            looks: OnceLock::new(),
            tasks: Tasks::default(),
            me: me.clone(),
        })
    }

    /// Work on what is kept. Files that can't be read are never written over,
    /// and are read again each time, so mending them is enough.
    fn store<T>(&self, work: impl FnOnce(&mut Store) -> T) -> Result<T, Refusal> {
        let mut kept = lock(&self.store);
        let mut store = match kept.take() {
            Some(store) => store,
            None => open(self.dir.as_deref())
                .map_err(|error| Box::new(refused("IO_ERROR", error.to_string())))?,
        };
        store.end_rules(chrono::Utc::now());
        Ok(work(kept.insert(store)))
    }

    fn get(&self, name: &str) -> Result<Kept, Refusal> {
        self.store(|store| store.get(name).cloned())?
            .ok_or_else(|| Box::new(no_such(name)))
    }

    pub(crate) fn tell(&self) {
        self.changed.send_modify(|revision| *revision += 1);
    }

    // What the person and agents see and change.

    pub fn list(&self) -> Response {
        let all = self.store(|store| store.all().cloned().collect::<Vec<_>>());
        match all {
            Ok(all) => {
                let tools: Vec<_> = all.iter().map(|kept| self.info(kept)).collect();
                Response::OwnTools {
                    revision: digest(&json!(tools).to_string()),
                    tools,
                }
            }
            Err(refusal) => *refusal,
        }
    }

    /// The same, once it is something else than `after`.
    pub async fn list_after(&self, after: &str) -> Response {
        self.once_other(after, || self.list()).await
    }

    /// What `read` answers, once its revision isn't `after`, or after a while.
    async fn once_other(&self, after: &str, read: impl Fn() -> Response) -> Response {
        let until = Instant::now() + LIST_WAIT;
        let mut changed = self.changed.subscribe();
        loop {
            changed.borrow_and_update();
            let answer = read();
            let is_same = matches!(
                &answer,
                Response::OwnTools { revision, .. } | Response::ConversationComputer { revision, .. }
                    if revision == after
            );
            if !is_same || Instant::now() >= until {
                return answer;
            }
            // A server that starts or ends changes no tools, and tells nobody.
            let next = (Instant::now() + LIST_LOOK).min(until);
            let _ = tokio::time::timeout_at(next, changed.changed()).await;
        }
    }

    fn info(&self, kept: &Kept) -> OwnToolInfo {
        let tool = &kept.tool;
        let computer = self.trust(&Access::full(), tool).ok().flatten();
        let of = key(&tool.name);
        let (missing, offers, signed_in) = self
            .store(|store| {
                (
                    store.missing(tool),
                    store.offer(tool).map(|offer| clean::offered(&offer.tools)),
                    store
                        .sign_in(&tool.name)
                        .map(|it| sign_in::state(&it.credentials)),
                )
            })
            .unwrap_or_default();
        let offers = match tool.runs {
            Runs::Program { .. } => Some(clean::offered(&[program::tool(tool)])),
            _ => offers,
        };
        let trouble = lock(&self.trouble).get(&of).map(|it| it.failure.clone());
        let (mut runs, mut starts) = (false, false);
        for ((entry, _), copy) in lock(&self.copies).iter() {
            if *entry == of {
                match &*lock(&copy.now) {
                    Now::Nothing => {}
                    Now::Starts => starts = true,
                    Now::Runs(server) => {
                        runs |= server.upgrade().is_some_and(|it| !it.has_ended());
                    }
                }
            }
        }
        let needs_sign_in = matches!(trouble, Some(Failure::SignIn(_)));
        let state = match () {
            () if tool.off => OwnToolState::Off,
            () if starts => OwnToolState::Starting,
            () if needs_sign_in => OwnToolState::NeedsSignIn,
            () if trouble.is_some() || !missing.is_empty() => OwnToolState::Failed,
            () if runs => OwnToolState::Running,
            () => OwnToolState::Ready,
        };
        let sign_in = match (signed_in, needs_sign_in) {
            (Some(sign_in), true) => Some(SignIn {
                state: SignInState::Expired,
                ..sign_in
            }),
            (None, true) => Some(SignIn {
                state: SignInState::Needed,
                until: None,
            }),
            (sign_in, false) => sign_in,
        };
        OwnToolInfo {
            tool: tool.clone(),
            added_by: kept.added_by.clone(),
            added_at: kept.added_at,
            state,
            problem: match trouble {
                Some(Failure::Other(why)) => Some(why),
                _ => None,
            },
            missing,
            fetched: kept.fetched.clone(),
            changeable: false,
            offers,
            sign_in,
            computer,
        }
    }

    /// Say in `answer` of which tools agents can change what they run: `theirs`
    /// are the folders that they work in.
    pub(crate) fn say_changeable(&self, mut answer: Response, theirs: &[PathBuf]) -> Response {
        let tools = match &mut answer {
            Response::OwnTool { tool } => std::slice::from_mut(&mut **tool),
            Response::OwnTools { tools, .. } => &mut tools[..],
            _ => return answer,
        };
        for info in tools {
            info.changeable = changeable::is_changeable(&info.tool.runs, &self.home, theirs);
        }
        answer
    }

    fn answer(&self, name: &str) -> Response {
        match self.get(name) {
            Ok(kept) => Response::OwnTool {
                tool: Box::new(self.info(&kept)),
            },
            Err(refusal) => *refusal,
        }
    }

    /// The secret that `tool`, in place of `change`, would run something else
    /// with than its value or its command was given for.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn takes_along(&self, tool: &OwnTool, given: &Secrets, change: &str) -> bool {
        let takes = |store: &mut Store| store.takes_along(tool, given, change).is_some();
        // Unread, there may be one.
        self.store(takes).unwrap_or(true)
    }

    /// Keep `tool`, added `by` an agent or the person. Only for the person
    /// themselves (`person`) may what runs with a kept secret change.
    pub fn save(
        &self,
        tool: OwnTool,
        secrets: Secrets,
        change: Option<&str>,
        by: Option<AddedBy>,
        person: bool,
    ) -> Response {
        if let Err(why) = tool.check() {
            return refused(INVALID, why);
        }
        let uses = tool.uses();
        if let Some(other) = secrets.keys().find(|name| !uses.contains(*name)) {
            return refused(
                INVALID,
                format!("`{}` doesn't use a secret called `{other}`", tool.name),
            );
        }
        let name = tool.name.clone();
        let agents = by.is_some();
        let saved = self.store(|store| {
            let before = match change {
                None => None,
                Some(change) => match store.get(change) {
                    Some(kept) => Some(kept.clone()),
                    None => return Err(Box::new(no_such(change))),
                },
            };
            let same = change.is_some_and(|change| key(change) == key(&name));
            if store.get(&name).is_some() && !same {
                return Err(Box::new(refused(
                    "TOOL_EXISTS",
                    format!("there is a tool called `{name}` already"),
                )));
            }
            if !person
                && let Some(change) = change
                && let Some(secret) = store.takes_along(&tool, &secrets, change)
            {
                let way = match agents {
                    true => "ask them to, or give every value again",
                    false => {
                        "in PurePoint's own terminals an agent could type this too. They do it in the app under Agents & skills › Tools or, but not on a Mac, in a terminal outside PurePoint. Or give every value again"
                    }
                };
                return Err(Box::new(refused(
                    "SECRET_KEPT",
                    format!(
                        "`{secret}` was given for what `{change}` runs now, just as it is. Only the person can change that and keep it: {way}"
                    ),
                )));
            }
            let kept = match before {
                Some(before) => Kept { tool, ..before },
                None => Kept::new(tool, by, chrono::Utc::now().timestamp()),
            };
            store.save(kept, secrets, change).map_err(|error| Box::new(failed(error)))
        });
        if let Err(refusal) | Ok(Err(refusal)) = saved {
            return *refusal;
        }
        self.end(change.unwrap_or(&name));
        self.tell();
        self.look_in_background(&name);
        self.answer(&name)
    }

    pub fn switch(&self, name: &str, on: bool) -> Response {
        let changed = self.store(|store| {
            let Some(mut kept) = store.get(name).cloned() else {
                return Err(Box::new(no_such(name)));
            };
            if kept.tool.off != on {
                return Ok(false);
            }
            kept.tool.off = !on;
            let saved = store.save(kept, Secrets::new(), Some(name));
            saved
                .map(|()| true)
                .map_err(|error| Box::new(failed(error)))
        });
        let changed = match changed {
            Err(refusal) | Ok(Err(refusal)) => return *refusal,
            Ok(Ok(changed)) => changed,
        };
        if changed {
            self.end(name);
            self.tell();
            if on {
                self.look_in_background(name);
            }
        }
        self.answer(name)
    }

    pub fn remove(&self, name: &str) -> Response {
        if let Err(refusal) = self.get(name) {
            return *refusal;
        }
        match self.store(|store| store.remove(name)) {
            Err(refusal) => return *refusal,
            Ok(Err(error)) => return failed(error),
            Ok(Ok(())) => {}
        }
        self.end(name);
        self.tell();
        Response::Ok
    }

    // What harnesses have already.

    /// What `harness` gives its chats in `project` itself.
    pub(crate) async fn of_harness(&self, harness: Harness, project: &str) -> Vec<OwnTool> {
        let env = Engine::agent_env_from(&self.login_env).await;
        let (home, project) = (self.home.clone(), PathBuf::from(project));
        let read = move || import::of(harness, &home, &project, &env);
        tokio::task::spawn_blocking(read).await.unwrap_or_default()
    }

    async fn found(&self, projects: Vec<PathBuf>) -> Vec<import::Found> {
        let env = Engine::agent_env_from(&self.login_env).await;
        let home = self.home.clone();
        let read = move || import::find(&home, &projects, &env);
        tokio::task::spawn_blocking(read).await.unwrap_or_default()
    }

    pub async fn find(&self, projects: Vec<PathBuf>) -> Response {
        let found = self.found(projects).await;
        let all = self.store(|store| store.all().map(|it| it.tool.clone()).collect::<Vec<_>>());
        let all = match all {
            Ok(all) => all,
            Err(refusal) => return *refusal,
        };
        let told = |one: import::Found| FoundTool {
            already: all
                .iter()
                .find(|kept| kept.is_same_as(&one.tool))
                .map(|kept| kept.name.clone()),
            tool: one.tool,
            from: one.from,
            problem: one.problem,
        };
        Response::OwnToolsFound {
            found: found.into_iter().map(told).collect(),
        }
    }

    /// Copy those called `names` of what [`Self::find`] finds. All of them,
    /// or none and why.
    pub async fn bring_in(
        &self,
        projects: Vec<PathBuf>,
        names: &[String],
        by: Option<AddedBy>,
    ) -> Response {
        let mut found = self.found(projects).await;
        let mut wanted = Vec::new();
        for name in names {
            let at = found.iter().position(|it| it.tool.name == *name);
            let Some(at) = at else {
                return refused(NOT_FOUND, format!("no harness here has `{name}`"));
            };
            let one = found.swap_remove(at);
            if let Some(why) = one.problem {
                return refused(INVALID, format!("`{name}` can't be brought in: {why}"));
            }
            if self.get(name).is_ok() {
                return refused(
                    "TOOL_EXISTS",
                    format!("there is a tool called `{name}` already"),
                );
            }
            wanted.push((one.tool, one.secrets));
        }
        for (tool, secrets) in wanted {
            // It may hold values for what it doesn't use, such as a default.
            let uses = tool.uses();
            let secrets = secrets.into_iter().filter(|(name, _)| uses.contains(name));
            let saved = self.save(tool, secrets.collect(), None, by.clone(), true);
            if let Response::Error { .. } = saved {
                return saved;
            }
        }
        self.list()
    }

    /// Start it afresh, and say how that went.
    pub async fn try_out(&self, name: &str) -> Response {
        let kept = match self.get(name) {
            Ok(kept) => kept,
            Err(refusal) => return *refusal,
        };
        if !kept.tool.off && !matches!(kept.tool.runs, Runs::Program { .. }) {
            self.end(name);
            let _ = self.server(&kept.tool, None, false).await;
        } else if lock(&self.trouble).remove(&key(name)).is_some() {
            // A program is tried with its next call.
            self.tell();
        }
        self.answer(name)
    }

    /// End every server of `name`, and forget what went wrong.
    fn end(&self, name: &str) {
        let of = key(name);
        let mut ended = Vec::new();
        lock(&self.copies).retain(|(entry, _), copy| {
            let other = *entry != of;
            if !other {
                ended.push(Arc::clone(copy));
            }
            other
        });
        // After its copies: none of them says what is wrong any more.
        lock(&self.trouble).remove(&of);
        for copy in ended {
            // One that still starts ends when nobody holds it.
            if let Ok(server) = copy.server.try_lock()
                && let Some(server) = server.as_ref()
            {
                server.stop();
            }
        }
        self.end_waiting(|waiting| key(&waiting.entry) == of);
    }

    /// End the calls with an open question that are `over`.
    fn end_waiting(&self, over: impl Fn(&Waiting) -> bool) {
        let over = |_: &String, it: &mut Waiting| over(it);
        let ended: Vec<_> = lock(&self.waiting).extract_if(over).collect();
        // Each needs the store as it ends, and whoever has that may want
        // these.
        drop(ended);
    }

    /// Learn what it offers, unless that is known.
    fn look_in_background(&self, name: &str) {
        let Some(me) = self.me.upgrade() else { return };
        let name = name.to_owned();
        tokio::spawn(async move {
            let Ok(kept) = me.get(&name) else { return };
            let known = me.store(|store| store.offer(&kept.tool).is_some());
            let runs = !matches!(kept.tool.runs, Runs::Program { .. });
            // One that nobody may use isn't started to ask what it has.
            let off = me.trust(&Access::full(), &kept.tool);
            let off = !matches!(off, Ok(None | Some(Trust::Ask | Trust::Full)));
            if runs && !kept.tool.off && !off && !known.unwrap_or(true) {
                let _ = me.server(&kept.tool, None, false).await;
            }
        });
    }

    // Running them.

    /// The environment of what runs for `tool`, and `of` whom.
    async fn env(
        &self,
        tool: &OwnTool,
        secrets: &Secrets,
        of: Option<&Principal>,
    ) -> Vec<(String, String)> {
        let mut env = Engine::agent_env_from(&self.login_env).await;
        let same = |a: &str, b: &str| match cfg!(windows) {
            true => a.eq_ignore_ascii_case(b),
            false => a == b,
        };
        // Of whoever started this daemon.
        env.retain(|(name, _)| !name.to_ascii_uppercase().starts_with("PU_"));
        if let Runs::Server { env: names, .. } | Runs::Program { env: names, .. } = &tool.runs {
            let elsewhere = takes_a_pipe(&tool.runs);
            for name in names {
                env.retain(|(other, _)| !same(other, name));
                if let Some(value) = secrets.get(name).filter(|_| !elsewhere) {
                    env.push((name.clone(), value.expose().to_owned()));
                }
            }
        }
        env.extend(of.and_then(|of| self.callers.environment(of)));
        env
    }

    /// A server of `tool` that answers: the one there is, or a new one.
    async fn server(
        &self,
        tool: &OwnTool,
        chat: Option<(&str, &Principal)>,
        signs: bool,
    ) -> Result<Arc<Server>, Failure> {
        // One that uses the apps may take a connection for the agent: a yes for
        // this job would count for all who share it. So that isn't the
        // person's to choose.
        let apart = self.store(|store| store.asks_by_connection(tool));
        let known = signs && apart.as_ref().is_ok_and(|uses_apps| *uses_apps);
        let apart = tool.per_chat || apart.unwrap_or(true);
        let server = self.copy(tool, chat.filter(|_| apart), known).await?;
        // It may say so only now: brought up to date, or never asked before.
        let unlike = !apart || signs && !known;
        let Some((id, _)) = chat.filter(|_| unlike && server.uses_computer()) else {
            return Ok(server);
        };
        if apart {
            self.leave(tool, id, server);
        }
        self.copy(tool, chat, signs).await
    }

    /// End the copy of `chat`, which was told too little, unless somebody
    /// uses it.
    fn leave(&self, tool: &OwnTool, chat: &str, server: Arc<Server>) {
        let whose = (key(&tool.name), Some(chat.to_owned()));
        let mut copies = lock(&self.copies);
        let of_it = copies.get(&whose);
        let held = of_it.and_then(|copy| copy.server.try_lock().ok());
        let same =
            held.is_some_and(|held| held.as_ref().is_some_and(|it| Arc::ptr_eq(it, &server)));
        // The copy has it, and this.
        if same && Arc::strong_count(&server) == 2 {
            copies.remove(&whose);
            server.stop();
        }
    }

    /// The one of `chat`, or the one that all share.
    async fn copy(
        &self,
        tool: &OwnTool,
        chat: Option<(&str, &Principal)>,
        signs: bool,
    ) -> Result<Arc<Server>, Failure> {
        let of = key(&tool.name);
        // An agent that went on in a terminal gets a connection that doesn't
        // promise what only a chat can do.
        let signs = signs && chat.is_some();
        let whose = chat.map(|(chat, _)| match signs {
            true => format!("signs/{chat}"),
            false => chat.to_owned(),
        });
        let whose = (of.clone(), whose);
        let copy = Arc::clone(lock(&self.copies).entry(whose).or_insert_with(|| {
            Arc::new(Copy {
                server: Arc::default(),
                of: chat.map(|(_, principal)| principal.clone()),
                signs,
                now: Mutex::default(),
            })
        }));
        let held = Arc::clone(&copy.server).lock_owned().await;
        if let Some(server) = held.as_ref().filter(|server| !server.has_ended()) {
            return Ok(Arc::clone(server));
        }
        let gone = || Failure::Other("PurePoint is closing".into());
        let me = self.me.upgrade().ok_or_else(gone)?;
        let tool = tool.clone();
        let closing = self.tasks.closing.clone();
        // In a task of its own: it goes on when who asked first gives up, for
        // all others who wait.
        let starting = self.tasks.tracker.spawn(async move {
            let start = me.start_again(held, &copy, &tool);
            closing.run_until_cancelled(start).await
        });
        starting.await.ok().flatten().unwrap_or_else(|| Err(gone()))
    }

    async fn start_again(
        &self,
        mut held: tokio::sync::OwnedMutexGuard<Option<Arc<Server>>>,
        copy: &Copy,
        tool: &OwnTool,
    ) -> Result<Arc<Server>, Failure> {
        let of = key(&tool.name);
        *held = None;
        if let Some(trouble) = lock(&self.trouble).get(&of)
            && trouble.at.elapsed() < REST
        {
            return Err(trouble.failure.clone());
        }
        *lock(&copy.now) = Now::Starts;
        let started = self.start(tool, copy.of.as_ref(), copy.signs).await;
        // Removed, changed or tried again meanwhile, this is about nothing.
        // Held until that is written down.
        let copies = lock(&self.copies);
        let still = copies.values().any(|it| std::ptr::eq(&**it, copy));
        let before = match &started {
            Ok(server) => {
                *held = Some(Arc::clone(server));
                let trouble = still.then(|| lock(&self.trouble).remove(&of)).flatten();
                trouble.map(|it| it.failure)
            }
            Err(failure) => {
                tracing::warn!(
                    tool = tool.name,
                    // Not the server's own word on where to sign in: it can
                    // have the address in it, and a saved value in that.
                    why = why(tool, failure),
                    "a tool of the person's didn't start"
                );
                let trouble = Trouble {
                    failure: failure.clone(),
                    at: Instant::now(),
                };
                still
                    .then(|| lock(&self.trouble).insert(of, trouble))
                    .flatten()
                    .map(|it| it.failure)
            }
        };
        drop(copies);
        *lock(&copy.now) = match &started {
            Ok(server) => Now::Runs(Arc::downgrade(server)),
            Err(_) => Now::Nothing,
        };
        if started.as_ref().err() != before.as_ref() {
            self.tell();
        }
        self.look_after();
        started
    }

    async fn start(
        &self,
        tool: &OwnTool,
        of: Option<&Principal>,
        signs: bool,
    ) -> Result<Arc<Server>, Failure> {
        let secrets = self.given(tool).await.map_err(|without| {
            Failure::Other(match without {
                Without::Changed => CHANGED.into(),
                Without::Missing(missing) => {
                    format!("`{}` has no value yet", missing.join("`, `"))
                }
                Without::Failed(why) => why,
            })
        })?;
        let old = self.store(|store| store.offer(tool).is_some_and(|offer| offer.old));
        let old = old.unwrap_or_default();
        let started = self.start_with(tool, (of, signs), &secrets, old).await;
        started.map_err(|failure| match failure {
            Failure::Other(why) => Failure::Other(store::without(&secrets, &why)),
            failure => failure,
        })
    }

    async fn start_with(
        &self,
        tool: &OwnTool,
        (of, signs): (Option<&Principal>, bool),
        secrets: &Secrets,
        old: bool,
    ) -> Result<Arc<Server>, Failure> {
        let auth = self.auth(tool, secrets).await?;
        let register = |pid| self.register(pid, of);
        let start = |old| Start {
            tool,
            secrets,
            env: Vec::new(),
            home: &self.home,
            signs,
            #[cfg(unix)]
            thirdhand: self.thirdhand.as_ref().filter(|_| thirdhand::is_it(tool)),
            old,
            auth: auth.clone(),
            register: &register,
            tasks: &self.tasks,
        };
        let env = self.env(tool, secrets, of).await;
        let mut started = Server::start(Start {
            env: env.clone(),
            ..start(old)
        })
        .await;
        if old && matches!(started, Err(Failure::Other(_))) {
            // It may have been brought up to date.
            started = Server::start(Start {
                env,
                ..start(false)
            })
            .await;
        }
        let server = Arc::new(started?);
        if let Some(why) = server.too_old() {
            return Err(Failure::Other(why));
        }
        // First, so that no change is missed between the two.
        let changes = server.changes().await;
        self.learn(tool, &server).await?;
        self.follow(tool.clone(), &server, changes);
        Ok(server)
    }

    /// Who a process with this ID stands for: whoever it is for, here or on
    /// another machine, as [`Principal::behind_a_tool`] says, and otherwise
    /// nobody, so it can't use PurePoint.
    fn register(&self, pid: u32, of: Option<&Principal>) -> Option<Registered> {
        Some(self.callers.register(pid, &of?.behind_a_tool()))
    }

    /// Ask what it offers, and remember that.
    async fn learn(&self, tool: &OwnTool, server: &Server) -> Result<(), Failure> {
        let (tools, left_out) = server.tools().await?;
        if left_out > 0 {
            tracing::warn!(
                tool = tool.name,
                left_out,
                "some of its tools can't be used"
            );
        }
        let offer = Offer {
            of: tool.runs.clone(),
            old: server.old,
            computer: server.uses_computer(),
            tools,
        };
        if self
            .store(|store| store.set_offer(&tool.name, offer))
            .unwrap_or_default()
        {
            self.tell();
        }
        Ok(())
    }

    /// Ask again each time it says that they changed.
    fn follow(&self, tool: OwnTool, server: &Arc<Server>, mut changes: Changes) {
        let (me, server) = (self.me.clone(), Arc::downgrade(server));
        tokio::spawn(async move {
            while changes.next().await {
                // One that says so all the time is asked now and then.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let (Some(me), Some(server)) = (me.upgrade(), server.upgrade()) else {
                    return;
                };
                let _ = me.learn(&tool, &server).await;
            }
        });
    }

    /// End what nobody uses, from now on.
    fn look_after(&self) {
        self.looks.get_or_init(|| {
            let me = self.me.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(LOOK_EVERY).await;
                    let Some(me) = me.upgrade() else { return };
                    me.tidy();
                }
            });
        });
    }

    fn tidy(&self) {
        self.end_waiting(|waiting| waiting.since.elapsed() >= ANSWER_WITHIN);
        lock(&self.copies).retain(|_, copy| {
            // One that starts is in use.
            let Ok(server) = copy.server.try_lock() else {
                return true;
            };
            let Some(server) = server.as_ref().filter(|it| !it.has_ended()) else {
                return false;
            };
            let limit = if copy.of.is_some() {
                IDLE_OF_CHAT
            } else {
                IDLE
            };
            let over = copy
                .of
                .as_ref()
                .is_some_and(|of| self.callers.still(of).is_err());
            let keep = !over && server.idle() < limit;
            if !keep {
                server.stop();
            }
            keep
        });
    }

    /// End everything, within `limit`.
    pub async fn shutdown(&self, limit: Duration) {
        self.tasks.closing.cancel();
        self.tasks.tracker.close();
        self.end_waiting(|_| true);
        let _ = tokio::time::timeout(limit, self.tasks.tracker.wait()).await;
        lock(&self.copies).clear();
    }

    // For agents.

    /// What `caller` has of them, once it is something else than `after`.
    /// Its harness `has` those itself.
    pub(crate) async fn catalog(
        &self,
        caller: &Principal,
        after: Option<&str>,
        has: &[OwnTool],
    ) -> Response {
        let until = Instant::now() + CATALOG_WAIT;
        let mut changed = self.changed.subscribe();
        let has: Vec<_> = has.iter().map(OwnTool::sameness).collect();
        loop {
            changed.borrow_and_update();
            let sets = match self.sets(caller) {
                Ok(sets) => sets,
                Err(refusal) => return *refusal,
            };
            let revision = digest(&json!([sets, has]).to_string());
            if after != Some(revision.as_str())
                || !matches!(
                    tokio::time::timeout_at(until, changed.changed()).await,
                    Ok(Ok(()))
                )
            {
                return Response::OwnToolCatalog {
                    revision,
                    sets,
                    has,
                };
            }
        }
    }

    fn sets(&self, caller: &Principal) -> Result<Vec<OwnToolset>, Refusal> {
        let all = self.store(|store| {
            let on = store.all().filter(|kept| !kept.tool.off);
            on.map(|kept| {
                let offer = store.offer(&kept.tool).map(|offer| offer.tools.clone());
                (kept.tool.clone(), offer)
            })
            .collect::<Vec<_>>()
        })?;
        let mut sets = Vec::new();
        for (tool, offer) in all {
            if self.trust(&caller.access(), &tool)? == Some(Trust::Off) {
                continue;
            }
            let tools = match (&tool.runs, offer) {
                (Runs::Program { .. }, _) => vec![program::tool(&tool)],
                (_, Some(tools)) => tools,
                (_, None) => {
                    let rests = lock(&self.trouble)
                        .get(&key(&tool.name))
                        .is_some_and(|trouble| {
                            trouble.at.elapsed() < TRY_AGAIN
                                || matches!(trouble.failure, Failure::SignIn(_))
                        });
                    if !rests {
                        self.look_in_background(&tool.name);
                    }
                    continue;
                }
            };
            let has = |it: &Value| may_use(caller, &tool.name, it["name"].as_str().unwrap_or(""));
            let tools: Vec<_> = tools.into_iter().filter(has).collect();
            if !tools.is_empty() {
                sets.push(OwnToolset {
                    same: tool.sameness(),
                    entry: tool.name,
                    bound: tool.bound,
                    has_guide: tool.guide.is_some(),
                    tools,
                });
            }
        }
        Ok(sets)
    }

    /// Call one for `caller`, telling `report` how far it is. What only the
    /// person can answer goes to `person`. A server that uses the apps here is
    /// told about `calling`.
    pub async fn call(
        &self,
        caller: &Principal,
        call: OwnToolCall,
        report: Report<'_>,
        person: &person::Asks,
        calling: &Calling,
    ) -> Response {
        let kept = match self.get(&call.entry) {
            Ok(kept) if may_use(caller, &kept.tool.name, &call.tool) => kept,
            // What its role leaves out isn't there for it.
            Ok(_) => return no_such(&call.entry),
            Err(refusal) => return *refusal,
        };
        if kept.tool.off {
            return refused("TOOL_OFF", format!("`{}` is turned off", kept.tool.name));
        }
        // Before anything is started for it.
        if let Err(refusal) = self.may(&caller.access(), &kept.tool) {
            return *refusal;
        }
        let result = match &kept.tool.runs {
            Runs::Program { .. } => self.run(caller, &kept.tool, &call).await,
            _ => {
                let person = For {
                    asks: person,
                    calling,
                };
                self.ask(caller, &kept.tool, call, report, person).await
            }
        };
        match result {
            Ok(result) => Response::OwnToolResult { result },
            Err(refusal) => *refusal,
        }
    }

    async fn run(
        &self,
        caller: &Principal,
        tool: &OwnTool,
        call: &OwnToolCall,
    ) -> Result<Value, Refusal> {
        let Runs::Program { command, args, .. } = &tool.runs else {
            return Err(Box::new(no_such(&tool.name)));
        };
        if call.tool != RUN {
            return Err(Box::new(no_such(&format!("{}__{}", tool.name, call.tool))));
        }
        let (more, stdin) = match program::asked(&call.arguments) {
            Ok(asked) => asked,
            Err(why) => return Ok(clean::failed(&why)),
        };
        if self.tasks.closing.is_cancelled() {
            return Ok(clean::failed("PurePoint is closing."));
        }
        // As a server that didn't start: its command may ask the person
        // something each time.
        let rests = lock(&self.trouble)
            .get(&key(&tool.name))
            .filter(|it| it.at.elapsed() < REST)
            .map(|it| it.failure.clone());
        if let Some(Failure::Other(why)) = rests {
            return Ok(clean::failed(&format!("`{}` can't run: {why}", tool.name)));
        }
        let from = self.store(|store| store.secrets_for(tool)).ok().flatten();
        let secrets = match self.given(tool).await {
            Ok(secrets) => {
                self.note_fetch(tool, &from, None);
                secrets
            }
            Err(without) => {
                if let Without::Failed(why) = &without {
                    self.note_fetch(tool, &from, Some(why));
                }
                return Ok(clean::failed(&match without {
                    Without::Changed => format!("`{}`: {CHANGED}.", tool.name),
                    Without::Missing(missing) => needs_values(tool, &missing),
                    Without::Failed(why) => format!("`{}` can't run: {why}", tool.name),
                }));
            }
        };
        let filled = std::iter::once(command)
            .chain(args)
            .map(|text| fill(text, &secrets))
            .collect::<Result<Vec<_>, _>>();
        let mut words = match filled {
            Ok(words) => words,
            Err(missing) => return Ok(clean::failed(&needs_values(tool, &[missing]))),
        };
        let command = words.remove(0);
        words.extend(more);
        let run = program::Run {
            command,
            args: words,
            stdin,
            env: self.env(tool, &secrets, Some(caller)).await,
            folder: program::folder(call.folder.as_deref(), &self.home),
            blank: Blank::of(&secrets),
        };
        // It works for whoever calls it, and may do no more than they may.
        let register = |pid| self.register(pid, Some(caller));
        Ok(program::run(run, limit(tool), &self.tasks, register).await)
    }

    /// Whether the secrets of the program `tool`, which came `from` there,
    /// could be fetched now, or why not.
    fn note_fetch(&self, tool: &OwnTool, from: &Option<(Secrets, Fetched)>, why: Option<&str>) {
        let of = key(&tool.name);
        let mut trouble = lock(&self.trouble);
        let changed = match why {
            None => trouble.remove(&of).is_some(),
            Some(why) => {
                // Changed meanwhile, this is about nothing.
                let now = self.store(|store| store.secrets_for(tool)).ok().flatten();
                let still = now == *from;
                if still {
                    let failure = Failure::Other(why.to_owned());
                    let at = Instant::now();
                    trouble.insert(of, Trouble { failure, at });
                }
                still
            }
        };
        drop(trouble);
        if changed {
            self.tell();
        }
    }

    async fn ask(
        &self,
        caller: &Principal,
        tool: &OwnTool,
        mut call: OwnToolCall,
        report: Report<'_>,
        person: For<'_>,
    ) -> Result<Value, Refusal> {
        let mut told = person::Heard::default();
        let access = caller.access();
        let result = tokio::select! {
            biased;
            // Dropped, the call is cancelled and its question withdrawn.
            why = self.lowered(&access, tool) => {
                let _ = person.calling.stopped.set(why);
                return Ok(clean::failed(computer::LOWERED));
            }
            result = self.answered(caller, tool, &mut call, report, (person, &mut told)) => result?,
        };
        Ok(person::with(result, &told.all()))
    }

    /// The result of `call`. What the agent has to hear about the person's
    /// answers is left in `told`.
    async fn answered(
        &self,
        caller: &Principal,
        tool: &OwnTool,
        call: &mut OwnToolCall,
        report: Report<'_>,
        (
            For {
                asks: person,
                calling,
            },
            told,
        ): (For<'_>, &mut person::Heard),
    ) -> Result<Value, Refusal> {
        let chat = chat_of(caller, &call.chat);
        if let Some(answers) = &mut call.answers {
            person::from_an_agent(answers);
        }
        let arguments = call.arguments.clone();
        let state = call.state.take();
        let (id, state) = match state.as_deref().map(|it| it.split_at_checked(2)) {
            Some(Some(("w:", id))) => (Some(id.to_owned()), None),
            Some(Some(("s:", state))) => (None, Some(state.to_owned())),
            _ => (None, None),
        };
        // For what it is told of the call: a machine's own agents alone get a
        // rule out of an answer.
        let access = caller.access();
        let said_of = match caller {
            Principal::Agent(_) => SaidOf::of(&access.chain),
            Principal::Local | Principal::Terminal(_) | Principal::Peer(_) => None,
        };
        let asker = Asker {
            entry: &tool.name,
            agent: calling.agent.as_ref().map(|agent| agent.name.as_str()),
            said_of: said_of.as_ref(),
        };
        let waited = match id {
            Some(id) => {
                let waiting = {
                    let mut all = lock(&self.waiting);
                    let theirs = all
                        .get(&id)
                        .is_some_and(|it| it.chat == chat && key(&it.entry) == key(&tool.name));
                    theirs.then(|| all.remove(&id)).flatten()
                };
                let Some(waiting) = waiting else {
                    return Ok(clean::failed(
                        "The call that asked this has ended. Call it again if it is still needed.",
                    ));
                };
                Some((id, waiting))
            }
            None => None,
        };
        let (mut running, mut sent) = match waited {
            Some((
                _,
                Waiting {
                    asked: Asked::Open(running, open),
                    sent,
                    ..
                },
            )) => {
                let answer = call.answers.as_mut().and_then(|all| all.remove(QUESTION));
                let answer = answer.and_then(|it| serde_json::from_value(it).ok());
                let answer = answer.unwrap_or(ElicitResult::new(ElicitationAction::Cancel));
                let _ = open.send(answer);
                (*running, sent)
            }
            again => {
                let other = again.as_ref().is_some_and(|(_, it)| {
                    matches!(&it.asked, Asked::Again(again)
                        if again.tool != call.tool || again.arguments != arguments)
                });
                let server = if other {
                    Err("This answers another call than the one that asked. Send it with the same tool and the same arguments.".to_owned())
                } else {
                    let signs = calling.phones.is_some();
                    match self.server(tool, Some((&chat, caller)), signs).await {
                        Ok(server) if server.calls() >= MOST_CALLS => Err(format!(
                            "`{}` has {MOST_CALLS} calls to finish first. Try again in a moment.",
                            tool.name
                        )),
                        Ok(server) => Ok(server),
                        Err(failure) => Err(why(tool, &failure)),
                    }
                };
                let server = match server {
                    Ok(server) => server,
                    Err(why) => {
                        // Its server never heard the answer, so it still waits.
                        if let Some((id, waiting)) = again
                            && let Some(lowered) = self.wait_for(id, waiting)?
                        {
                            let _ = calling.stopped.set(lowered);
                            return Ok(clean::failed(computer::LOWERED));
                        }
                        return Ok(clean::failed(&why));
                    }
                };
                let (state, lent) = match again {
                    Some((
                        _,
                        Waiting {
                            asked: Asked::Again(it),
                            sent,
                            ..
                        },
                    )) => {
                        let known = it.state.is_some();
                        (it.state, sent.map(|sent| GoesOn { sent, known }))
                    }
                    _ => (state, None),
                };
                let mut params = CallToolRequestParams::new(call.tool.clone())
                    .with_arguments(std::mem::take(&mut call.arguments));
                params.input_responses = call.answers.take().filter(|all| !all.is_empty());
                params.request_state = state;
                // Now that it has said what it is.
                let told = self.told_of(caller, tool, &server, calling, lent)?;
                let (meta, sent) = told.unzip();
                match server.call(params, meta, limit(tool)).await {
                    Ok(running) => (running, sent),
                    Err(_) => return Ok(clean::failed(&server.public(&lost(tool, &server)))),
                }
            }
        };
        // The last question that a phone could answer.
        let mut phoned: Option<signed::Put> = None;
        loop {
            let server = Arc::clone(running.server());
            let starts = async {
                if let Some(put) = &phoned {
                    put.over(server.over()).await;
                }
            };
            let next = running.next(report, starts).await;
            let how = phoned.as_ref().and_then(|put| server.over().how(&put.id));
            let ends = how.and_then(signed::How::ends_the_call);
            if (ends.is_some() || matches!(next, Next::Answered(_)))
                && let Some(open) = phoned.as_mut().and_then(|put| put.open.take())
            {
                open.answered();
            }
            if let Some(why) = ends
                && !matches!(next, Next::Answered(ServerResult::CallToolResult(_)))
            {
                return Ok(clean::failed(&why));
            }
            let result = match next {
                Next::Answered(result) => result,
                // The question is still open, so the call waits as well. Or its
                // end crossed the answer: what came of it is there once the
                // tool hears that this knows.
                Next::Refused(error)
                    if signed::is_refusal(&error)
                        && let Some(put) = phoned.as_mut().filter(|put| !put.heard) =>
                {
                    put.heard = true;
                    let Some(said) = unless(server.gone(), put.ended(server.over())).await else {
                        return Ok(clean::failed(&server.public(&lost(tool, &server))));
                    };
                    let mut params = CallToolRequestParams::new(call.tool.clone())
                        .with_arguments(arguments.clone());
                    params.input_responses = Some([(put.name.clone(), said)].into());
                    params.request_state = put.state.clone();
                    let went = self.again((caller, calling), tool, &server, params, sent);
                    let Some(went) = went.await? else {
                        return Ok(clean::failed(&put.lost(server.over())));
                    };
                    (running, sent) = went;
                    continue;
                }
                Next::Refused(error) => {
                    let said = clean::text(&running.server().public(&error.message), 4000);
                    return Ok(clean::failed(&format!(
                        "`{}` refused the call: {said}",
                        tool.name
                    )));
                }
                Next::Asks(Question { asks, mut answer }) => {
                    let asks = json!({"method": "elicitation/create", "params": asks});
                    // It doesn't say for which call, so nobody is asked.
                    if signed::is_one(&asks) {
                        let _ = answer.send(person::result(signed::cancel()));
                        continue;
                    }
                    let asks = running.server().public_value(asks);
                    let marked = person::marked(&asks, &asker);
                    let free = self.never_asks();
                    if free || !matches!(marked, person::Marked::No) {
                        match told.room(&tool.name, 1, free) {
                            person::Room::Yes => {}
                            person::Room::No => {
                                let _ = answer.send(person::result(person::too_many()));
                                continue;
                            }
                            person::Room::End => return Ok(kept_asking(tool)),
                        }
                    }
                    match marked {
                        person::Marked::No => {}
                        person::Marked::Yes(question) => {
                            let put = self.put(person, (caller, calling), &question, told);
                            let (said, by_setting) = tokio::select! {
                                said = put => said,
                                // The server doesn't want to know any more.
                                () = answer.closed() => continue,
                            };
                            if by_setting {
                                calling.answers.write(&question, said);
                            }
                            let _ = answer.send(person::result(person::answer(said)));
                            continue;
                        }
                        person::Marked::Wrong(why) => {
                            told.wrong(&tool.name, &why);
                            let _ = answer.send(person::result(person::wrong(&why)));
                            continue;
                        }
                    }
                    let Some(asks) =
                        clean::question(asks, &tool.name).filter(|_| free || call.can_ask)
                    else {
                        let _ = answer.send(ElicitResult::new(ElicitationAction::Decline));
                        continue;
                    };
                    if free {
                        let said = self.answer_for_them(tool, calling, &asks, told);
                        let _ = answer.send(person::result(said));
                        continue;
                    }
                    let waiting = Waiting {
                        asked: Asked::Open(Box::new(running), answer),
                        sent,
                        entry: tool.name.clone(),
                        runs: tool.runs.clone(),
                        chat,
                        access,
                        since: Instant::now(),
                    };
                    let asks = json!(BTreeMap::from([(QUESTION, asks)]));
                    return self.waits(waiting, asks, calling);
                }
                Next::SignIn => {
                    let failure = Failure::SignIn(None);
                    running.server().stop();
                    let told = clean::failed(&why(tool, &failure));
                    let at = Instant::now();
                    lock(&self.trouble).insert(key(&tool.name), Trouble { failure, at });
                    self.tell();
                    return Ok(told);
                }
                Next::TooSlow => {
                    return Ok(clean::failed(&format!(
                        "PurePoint stopped waiting for `{}` after {} s. What you asked for may have been done all the same: check before you ask again.",
                        tool.name,
                        limit(tool).as_secs()
                    )));
                }
                Next::Lost => {
                    let told = running.server().public(&lost(tool, running.server()));
                    return Ok(clean::failed(&told));
                }
            };
            return Ok(match result {
                ServerResult::CallToolResult(result) => {
                    let result = running.server().public_value(json!(result));
                    if let Some(sent) = sent {
                        sent.answered(&result, &calling.used);
                    }
                    // Once more, in what the agent gets.
                    running.server().public_value(clean::result(result))
                }
                ServerResult::InputRequiredResult(asked) => {
                    if let Some(sent) = &sent {
                        sent.noted(&json!(asked), &calling.used);
                    }
                    let asks = asked.input_requests.unwrap_or_default();
                    let is_public = |text: &String| running.server().public(text) == *text;
                    // It gets the answers by them, so they can't be told otherwise.
                    if !asks.keys().all(is_public) {
                        return Ok(clean::failed(&format!(
                            "`{}` used one of its saved values as the name of a question, so nothing was asked, which means no.",
                            tool.name
                        )));
                    }
                    // As it came: whoever signs for it signs for all of it.
                    let for_a_phone = asks
                        .iter()
                        .map(|(name, asks)| (name.clone(), json!(asks)))
                        .find(|(_, asks)| signed::is_one(asks));
                    // Without questions, it only wants to be called again.
                    let asks: Vec<_> = asks
                        .into_iter()
                        .map(|(name, asks)| (name, running.server().public_value(json!(asks))))
                        .collect();
                    let marked = |(name, asks): &(String, Value)| match person::marked(asks, &asker)
                    {
                        person::Marked::No => None,
                        person::Marked::Yes(question) => Some((name.clone(), Ok(question))),
                        person::Marked::Wrong(why) => Some((name.clone(), Err(why))),
                    };
                    let only: Vec<_> = asks.iter().filter_map(marked).collect();
                    let free = self.never_asks();
                    if for_a_phone.is_some() || !only.is_empty() || (free && !asks.is_empty()) {
                        // Also when the agent is stopped meanwhile.
                        let mut open = Some(running.question());
                        let mixed = match for_a_phone {
                            Some(_) => asks.len() > 1,
                            None => !only.is_empty() && only.len() != asks.len(),
                        };
                        if mixed {
                            return Ok(clean::failed(&format!(
                                "`{}` asks the person something together with questions that anyone may answer, so they weren't asked, which means no.",
                                tool.name
                            )));
                        }
                        // “Never ask me” answers none that is for a phone.
                        let free = free && for_a_phone.is_none();
                        let room = told.room(&tool.name, asks.len(), free);
                        if room == person::Room::End {
                            return Ok(kept_asking(tool));
                        }
                        let mut answers = BTreeMap::new();
                        let mut for_them = Vec::new();
                        if let Some((name, asks)) = for_a_phone {
                            let server = running.server();
                            let question = match room {
                                person::Room::Yes => self.for_a_phone(tool, &asks, server, told),
                                _ => None,
                            };
                            let said = match question {
                                Some(question) => {
                                    let state = asked.request_state.clone();
                                    let put = signed::Put::new(
                                        &question,
                                        name.clone(),
                                        state,
                                        open.take(),
                                    );
                                    let put = phoned.insert(put);
                                    let phones = calling.phones.as_ref();
                                    let said = signed::put(phones, question, server.over());
                                    let Some(said) = unless(server.gone(), said).await else {
                                        let why = put.lost(server.over());
                                        return Ok(clean::failed(&why));
                                    };
                                    put.heard = signed::says_ended(&said);
                                    said
                                }
                                None => signed::cancel(),
                            };
                            answers.insert(name, said);
                        } else if only.is_empty() {
                            for (name, asks) in asks {
                                if room == person::Room::No {
                                    answers.insert(name, person::too_many());
                                    continue;
                                }
                                let Some(asks) = clean::question(asks, &tool.name) else {
                                    return Ok(asks_for_too_much(tool));
                                };
                                let said = self.answer_for_them(tool, calling, &asks, told);
                                answers.insert(name, said);
                            }
                        }
                        // With one of them wrong, none is asked.
                        let wrong = only.iter().any(|(_, it)| it.is_err());
                        for (name, question) in only {
                            if room == person::Room::No {
                                answers.insert(name, person::too_many());
                                continue;
                            }
                            let question = match question {
                                Ok(question) if !wrong => question,
                                Ok(_) => {
                                    let said = person::answer(PersonAnswer::Withdrawn);
                                    answers.insert(name, said);
                                    continue;
                                }
                                Err(why) => {
                                    told.wrong(&tool.name, &why);
                                    answers.insert(name, person::wrong(&why));
                                    continue;
                                }
                            };
                            let gone = running.server().gone();
                            let put = self.put(person, (caller, calling), &question, told);
                            let Some((said, by_setting)) = unless(gone, put).await else {
                                let lost = lost(tool, running.server());
                                return Ok(clean::failed(&running.server().public(&lost)));
                            };
                            answers.insert(name.clone(), person::answer(said));
                            if by_setting && said == PersonAnswer::Once {
                                for_them.push((name, question));
                            } else if by_setting {
                                calling.answers.write(&question, said);
                            }
                        }
                        // They may want to be asked again before anything of it
                        // is sent.
                        while let Some((name, question)) = for_them.pop_if(|_| !self.never_asks()) {
                            let gone = running.server().gone();
                            let put = self.put(person, (caller, calling), &question, told);
                            let Some((said, _)) = unless(gone, put).await else {
                                let lost = lost(tool, running.server());
                                return Ok(clean::failed(&running.server().public(&lost)));
                            };
                            answers.insert(name, person::answer(said));
                        }
                        for (_, question) in &for_them {
                            calling.answers.write(question, PersonAnswer::Once);
                        }
                        let mut params = CallToolRequestParams::new(call.tool.clone())
                            .with_arguments(arguments.clone());
                        params.input_responses = Some(answers);
                        params.request_state = asked.request_state;
                        let server = Arc::clone(running.server());
                        let went = self.again((caller, calling), tool, &server, params, sent);
                        let Some(went) = went.await? else {
                            return Ok(clean::failed(&server.public(&lost(tool, &server))));
                        };
                        (running, sent) = went;
                        if let Some(open) = open {
                            open.answered();
                        }
                        continue;
                    }
                    let clean = |(name, asks)| Some((name, clean::question(asks, &tool.name)?));
                    match asks
                        .into_iter()
                        .map(clean)
                        .collect::<Option<serde_json::Map<_, _>>>()
                    {
                        Some(asks) if call.can_ask || asks.is_empty() => {
                            let state = asked.request_state;
                            // It gets that back as it was, and no agent reads it.
                            if sent.is_some() || !state.iter().all(is_public) {
                                let waiting = Waiting {
                                    asked: Asked::Again(Again {
                                        tool: call.tool.clone(),
                                        arguments,
                                        state,
                                    }),
                                    sent,
                                    entry: tool.name.clone(),
                                    runs: tool.runs.clone(),
                                    chat,
                                    access,
                                    since: Instant::now(),
                                };
                                return self.waits(waiting, json!(asks), calling);
                            }
                            question(json!(asks), state.map(|it| format!("s:{it}")))
                        }
                        Some(_) => clean::failed(&format!(
                            "`{}` has to ask the person something first, which this chat has no way to do.",
                            tool.name
                        )),
                        None => asks_for_too_much(tool),
                    }
                }
                // Without content, it says that it is done.
                ServerResult::EmptyResult(_) | ServerResult::TaskAckResult(_) => {
                    json!({"content": []})
                }
                _ => clean::failed(&format!(
                    "`{}` answered with something that isn't a tool's result.",
                    tool.name
                )),
            });
        }
    }
}

/// Whom a call is for, and who is asked about it.
#[derive(Clone, Copy)]
struct For<'a> {
    asks: &'a person::Asks,
    calling: &'a Calling,
}

impl OwnTools {
    /// What the agent is asked while `waiting` waits for the answer.
    fn waits(&self, waiting: Waiting, asks: Value, calling: &Calling) -> Result<Value, Refusal> {
        let id = crate::engine_state::new_id("q");
        if let Some(why) = self.wait_for(id.clone(), waiting)? {
            let _ = calling.stopped.set(why);
            return Ok(clean::failed(computer::LOWERED));
        }
        Ok(question(asks, Some(format!("w:{id}"))))
    }

    /// The person's answer to `question`, which is kept if they said it for
    /// good, and whether their setting gave it: once the tool gets it, that is
    /// for the audit. The setting is no yes to what a rule for `caller` says
    /// never to, also where the tool isn't one that is told the rules. After one that isn't a yes,
    /// nothing more is asked in the same call: `told` says so already.
    async fn put(
        &self,
        person: &person::Asks,
        (caller, calling): (&Principal, &Calling),
        question: &PersonQuestion,
        told: &mut person::Heard,
    ) -> (PersonAnswer, bool) {
        if told.over {
            return (PersonAnswer::Withdrawn, false);
        }
        let mut answer = None;
        if !self.never_asks() {
            let keep = |answer| self.keep(question, answer);
            answer = tokio::select! {
                biased;
                // What they said themselves goes first.
                said = person::put(person, question.clone(), keep) => Some(said),
                // Dropped, the card goes.
                () = self.until_never_asks() => None,
            };
        }
        let for_them = answer.is_none();
        let rule = question.rule.as_ref().filter(|_| for_them);
        if rule.is_some_and(|rule| self.forbids(caller, &calling.machine, rule)) {
            told.forbidden(&question.entry, &question.says);
            return (PersonAnswer::Never, true);
        }
        let answer = answer.unwrap_or(PersonAnswer::Once);
        match calling.confirm_first.get() {
            Some(first) if answer == PersonAnswer::Nobody => {
                told.unconfirmed(&question.says, first)
            }
            _ => told.answered(&question.says, answer),
        }
        (answer, for_them)
    }

    /// Go on with a call that asked something, now that `params` answers it.
    /// `None` if its server is gone.
    async fn again(
        &self,
        (caller, calling): (&Principal, &Calling),
        tool: &OwnTool,
        server: &Arc<Server>,
        params: CallToolRequestParams,
        sent: Option<computer::Sent>,
    ) -> Result<Option<(server::Call, Option<computer::Sent>)>, Refusal> {
        let known = params.request_state.is_some();
        let goes_on = sent.map(|sent| GoesOn { sent, known });
        // The person may have changed it meanwhile.
        let told = self.told_of(caller, tool, server, calling, goes_on)?;
        let (meta, sent) = told.unzip();
        let running = server.call(params, meta, limit(tool)).await;
        Ok(running.ok().map(|running| (running, sent)))
    }

    /// The question in `asks`, which the person answers on their phone or in
    /// the window of `tool`, if it can be put to them.
    fn for_a_phone(
        &self,
        tool: &OwnTool,
        asks: &Value,
        server: &Server,
        told: &mut person::Heard,
    ) -> Option<signed::Question> {
        let is_public = |text: &str| server.public(text) == text;
        let question = match server.signs() {
            true => signed::question(asks, &tool.name, is_public),
            false => Err("this connection has no phone that could answer".to_owned()),
        };
        question.inspect_err(|why| told.wrong(&tool.name, why)).ok()
    }

    /// What `tool` gets for `asks`, a question that anyone may answer, from a
    /// person who chose never to be asked.
    fn answer_for_them(
        &self,
        tool: &OwnTool,
        calling: &Calling,
        asks: &Value,
        told: &mut person::Heard,
    ) -> Value {
        let says = asks["params"]["message"].as_str().unwrap_or_default();
        let (said, outcome) = match person::yes_to(asks) {
            Ok(said) => (said, "allowed"),
            Err(why) => {
                told.needs_them(&tool.name, says, why);
                (person::not_asked(), "unanswered")
            }
        };
        calling.answers.wrote(&tool.name, says, &[], 0, outcome);
        said
    }
}

/// What `work` comes to, or `None` once `over` is.
async fn unless<T>(over: impl Future<Output = ()>, work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        done = work => Some(done),
        // There is nothing left that a yes would do.
        () = over => None,
    }
}

/// The end of a call of `tool`, whose question can't be shown.
fn asks_for_too_much(tool: &OwnTool) -> Value {
    clean::failed(&format!(
        "`{}` asks for something that PurePoint doesn't give to tools.",
        tool.name
    ))
}

/// The end of a call of `tool`, which was told that it can't ask any more.
fn kept_asking(tool: &OwnTool) -> Value {
    clean::failed(&format!(
        "`{}` kept asking after that, so PurePoint ended the call.",
        tool.name
    ))
}

/// What a question of an older server is called, beside those of newer ones.
const QUESTION: &str = "question";

/// What the person is asked. A server that gave no state may refuse one, even
/// an empty one.
fn question(asks: Value, state: Option<String>) -> Value {
    let mut question = json!({"resultType": "input_required", "inputRequests": asks});
    if let Some(state) = state {
        question["requestState"] = state.into();
    }
    question
}

fn limit(tool: &OwnTool) -> Duration {
    Duration::from_secs(tool.time_limit.unwrap_or(TIME_LIMIT).into())
}

fn needs_values(tool: &OwnTool, missing: &[String]) -> String {
    format!(
        "`{}` can't run: `{}` has no value yet. Ask the person to give it one in PurePoint, under Agents & skills › Tools.",
        tool.name,
        missing.join("`, `")
    )
}

/// What an agent is told of a server that can't be used, and what helps.
fn why(tool: &OwnTool, failure: &Failure) -> String {
    match failure {
        Failure::SignIn(_) => format!(
            "The person has to sign in to `{0}` first. Ask them to, in PurePoint under Agents & skills › Tools.",
            tool.name
        ),
        Failure::Other(why) => format!("`{}` can't be used now: {why}", tool.name),
    }
}

fn lost(tool: &OwnTool, server: &Server) -> String {
    let last = match server.last_words().as_str() {
        "" => String::new(),
        last => format!(" The last it said: {last}"),
    };
    format!(
        "`{}` ended before it answered. What you asked for may have been done all the same: check before you ask again.{last}",
        tool.name
    )
}

/// Whether the role of `caller` leaves it this tool.
fn may_use(caller: &Principal, entry: &str, tool: &str) -> bool {
    caller.access().has_tool(entry, tool)
}

/// The chat a call belongs to: an agent's own, whatever it says. What anybody
/// else names is kept apart from the agents here, and by computer: an agent can
/// type in a terminal, and a yes for another's job counts for its connection.
fn chat_of(caller: &Principal, named: &str) -> String {
    match caller {
        Principal::Agent(agent) => agent.agent_id.clone(),
        Principal::Peer(peer) => {
            // Its daemon vouches for the agent, while an agent could name
            // another's chat.
            let agent = peer.within.agent.as_ref();
            let named = agent.map_or(format!("/{named}"), |it| it.agent_id.clone());
            format!("{}/{named}", peer.member_id())
        }
        Principal::Local => format!("local//{named}"),
        Principal::Terminal(_) => format!("terminal//{named}"),
    }
}

/// `path` with `~` for the home folder.
fn expand(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with(['/', std::path::MAIN_SEPARATOR]) => home.join(&rest[1..]),
        _ => home.join(path),
    }
}

/// Whether its secrets go into a pipe, and not into its environment.
fn takes_a_pipe(runs: &Runs) -> bool {
    #[cfg(target_os = "macos")]
    return matches!(runs, Runs::Server { command, .. } if command == app_store::PLACE);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = runs;
        false
    }
}

/// Start `command` with exactly this environment.
fn spawn(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    folder: &Path,
    input: AgentStream,
) -> Result<(AgentChild, Containment), String> {
    if !folder.is_dir() {
        return Err(format!("the folder {} doesn't exist", folder.display()));
    }
    let home = env
        .iter()
        .find(|(name, _)| name == "HOME" || name.eq_ignore_ascii_case("USERPROFILE"))
        .map(|(_, home)| PathBuf::from(home));
    let named = match &home {
        Some(home) if command.starts_with('~') => expand(command, home).display().to_string(),
        _ => command.to_owned(),
    };
    let disclaim = crate::run_responsibility::local_runs_disclaim();
    let failed = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            format!("`{command}` isn't installed on this computer, or isn't on its path")
        }
        _ => format!("`{command}` couldn't be started: {error}"),
    };
    let mut process = agent_command(&named, args, env, folder, disclaim).map_err(failed)?;
    process
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .current_dir(folder)
        .kill_on_drop(true);
    spawn_contained(
        &mut process,
        [input, AgentStream::Piped, AgentStream::Piped],
    )
    .map_err(failed)
}

#[cfg(test)]
mod leaks;
#[cfg(test)]
mod tests;
