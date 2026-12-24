//! The pull request watch in the daemon: finds a chat's pull request when a
//! turn ends in a worktree whose branch has none linked, keeps the link on
//! the chat, and runs the scheduler against the engine.

use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use pu_core::types::{
    AgentEntry, ChatPullRequest, Manifest, PauseReason, PullRequestLink, PullRequestState,
    TriggerEvent,
};
use serde::{Deserialize, Serialize};

use super::PrReading;
use super::PrState;
use super::evaluate::Occurrence;
use super::gh::{self, Found, GhError, PrRef, Programs, Runner};
use super::policy::Pause;
use super::scheduler::{Follower, Host, Scheduler, StoredWatch};
use crate::engine::Engine;
use crate::engine::trigger_state;

/// How often the watch looks at its projects. Reads happen only when due.
const TICK: Duration = Duration::from_secs(15);
/// Each project's watches, under its `.pu/`.
const WATCH_FILE: &str = "pr-watches.json";

/// The last ended turn of a live chat: the moment to look for a new pull
/// request.
pub(crate) trait Turns: Send + Sync {
    fn ended(&self, agent_id: &str) -> impl Future<Output = Option<String>> + Send;
}

struct LiveTurns(Weak<Engine>);

impl Turns for LiveTurns {
    async fn ended(&self, agent_id: &str) -> Option<String> {
        let turn = self
            .0
            .upgrade()?
            .live_chat(agent_id)?
            .trigger_view()
            .await
            .ended_turn();
        (!turn.is_empty()).then_some(turn)
    }
}

/// A project's watches and the turns already looked at, persisted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct WatchFile {
    #[serde(default)]
    watches: BTreeMap<String, StoredWatch>,
    /// Per chat, the last turn a look was made for: one look per turn.
    #[serde(default)]
    looked: BTreeMap<String, String>,
}

fn watch_key(pr: &PrRef) -> String {
    format!("{}#{}", pr.repo, pr.number)
}

fn watch_path(root: &str) -> std::path::PathBuf {
    pu_core::paths::pu_dir(Path::new(root)).join(WATCH_FILE)
}

/// Delete the watches of a project only now added to this computer: whoever
/// wrote them could hide reviews behind a watermark, or say a chat was told
/// what it wasn't (C3.5).
pub(crate) fn discard_watches(root: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(pu_core::paths::pu_dir(root).join(WATCH_FILE)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

impl WatchFile {
    async fn load(root: &str) -> Self {
        let path = watch_path(root);
        let text = tokio::fs::read_to_string(&path).await;
        match text {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(path = %path.display(), %error, "pull request watches unreadable; starting over");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    async fn save(&self, root: &str) {
        let path = watch_path(root);
        let bytes = serde_json::to_vec(self).expect("watches serialize");
        let written = tokio::task::spawn_blocking(move || {
            pu_core::private_fs::write_private_file(&path, &bytes)
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::warn!(root, "pull request watches could not be saved");
        }
    }

    /// Keep only what a chat in `manifest` still links or is.
    fn prune(&mut self, manifest: &Manifest) {
        let chats = chats(manifest);
        let linked: Vec<String> = chats
            .iter()
            .filter_map(|(_, agent)| agent.pull_request.as_ref())
            .map(|pr| watch_key(&pr_ref(pr)))
            .collect();
        self.watches.retain(|key, _| linked.contains(key));
        self.looked
            .retain(|id, _| chats.iter().any(|(_, agent)| &agent.id == id));
    }
}

fn pr_ref(pr: &ChatPullRequest) -> PrRef {
    PrRef {
        repo: pr.repo.clone(),
        number: pr.link.number,
    }
}

/// Every chat in a worktree, with that worktree's branch.
fn chats(manifest: &Manifest) -> Vec<(&str, &AgentEntry)> {
    let worktrees = manifest.worktrees.values();
    worktrees
        .flat_map(|wt| {
            wt.agents
                .values()
                .map(move |agent| (wt.branch.as_str(), agent))
        })
        .filter(|(_, agent)| agent.mode.is_chat())
        .collect()
}

/// Linked to an open pull request of `branch`.
fn linked(agent: &AgentEntry, branch: &str) -> bool {
    agent
        .pull_request
        .as_ref()
        .is_some_and(|pr| pr.link.state == PullRequestState::Open && pr.branch == branch)
}

/// The pull request events it has a trigger on for, switched on and not
/// paused.
fn follows_now(agent: &AgentEntry) -> BTreeSet<TriggerEvent> {
    let triggers = agent.triggers.iter().map(|stored| &stored.trigger);
    triggers
        .filter(|trigger| trigger.is_on() && trigger.spec.event.is_pull_request())
        .map(|trigger| trigger.spec.event)
        .collect()
}

/// Chats linked to a pull request of their worktree's branch, open or not:
/// one resumed after a merge still hears of it (C3.5).
fn followers(manifest: &Manifest, root: &str) -> Vec<Follower> {
    chats(manifest)
        .into_iter()
        .filter_map(|(branch, agent)| {
            let pr = agent
                .pull_request
                .as_ref()
                .filter(|pr| pr.branch == branch)?;
            let follows = if agent.suspended {
                BTreeSet::new()
            } else {
                follows_now(agent)
            };
            Some(Follower {
                agent_id: agent.id.clone(),
                pr: pr_ref(pr),
                root: root.into(),
                active: !agent.suspended && (!follows.is_empty() || agent.offers_pr_events()),
                follows,
            })
        })
        .collect()
}

fn reason(pause: Pause) -> (PauseReason, Option<String>) {
    match pause {
        Pause::GithubFailures(detail) => (PauseReason::GithubFailures, Some(detail)),
        Pause::GithubUnavailable => (PauseReason::GithubUnavailable, None),
        Pause::CommentLimit => (PauseReason::CommentLimit, None),
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The scheduler's view of one project.
struct ProjectHost<'a, R: Runner> {
    engine: &'a Engine,
    root: &'a str,
    runner: &'a R,
    bots: Vec<String>,
    file: Mutex<WatchFile>,
    followers: Vec<Follower>,
}

impl<R: Runner> Host for ProjectHost<'_, R> {
    fn followers(&self) -> Vec<Follower> {
        self.followers.clone()
    }

    async fn read(&self, root: &Path, pr: &PrRef) -> Result<PrReading, GhError> {
        gh::read(self.runner, root, pr, &self.bots).await
    }

    async fn observed(&self, pr: &PrRef, reading: &PrReading) {
        let link = PullRequestLink {
            number: reading.number,
            url: reading.url.clone(),
            title: reading.title.clone(),
            state: match reading.state {
                PrState::Open => PullRequestState::Open,
                PrState::Merged => PullRequestState::Merged,
                PrState::Closed => PullRequestState::Closed,
            },
        };
        for follower in self.followers.iter().filter(|f| &f.pr == pr) {
            let link = link.clone();
            self.engine
                .change_pull_request(self.root, &follower.agent_id, move |current| {
                    let current = current.as_mut()?;
                    (current.link != link).then(|| current.link = link)
                })
                .await;
        }
    }

    async fn publish(&self, agent_id: &str, occurrences: Vec<Occurrence>) -> bool {
        let occurrences = occurrences.into_iter().map(Into::into).collect();
        match self
            .engine
            .publish_trigger_events(self.root, agent_id, occurrences)
            .await
        {
            Ok(kept) => kept,
            Err(error) => {
                tracing::warn!(agent = agent_id, %error, "pull request events not recorded");
                false
            }
        }
    }

    async fn pause(&self, agent_id: &str, pause: Pause) {
        self.engine
            .pause_pr_triggers(self.root, agent_id, pause)
            .await;
    }

    fn load(&self, pr: &PrRef) -> Option<StoredWatch> {
        let file = self.file.lock().expect("watch file");
        file.watches.get(&watch_key(pr)).cloned()
    }

    fn save(&self, pr: &PrRef, watch: &StoredWatch) {
        let mut file = self.file.lock().expect("watch file");
        file.watches.insert(watch_key(pr), watch.clone());
    }

    async fn persist(&self) {
        let file = self.file.lock().expect("watch file").clone();
        file.save(self.root).await;
    }

    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now()
    }
}

impl Engine {
    /// Watch the pull requests of every registered project's chats, until
    /// the engine goes.
    pub fn start_pr_watch(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let programs = Arc::new(engine.watch_programs().await);
            let weak = Arc::downgrade(&engine);
            drop(engine);
            let turns = Arc::new(LiveTurns(weak.clone()));
            run_pr_watch(weak, programs, turns, TICK).await;
        });
    }

    /// `gh` and `git` as the watch runs them: on the login shell's `PATH`,
    /// which `git_exec` and agents get too.
    async fn watch_programs(&self) -> Programs {
        let env = self.login_env.get_or_init(Self::resolve_login_env).await;
        let login = env.iter().find(|(key, _)| key == "PATH");
        Programs {
            path: gh_path(
                std::env::var("PU_PR_WATCH_PATH").ok(),
                login.map(|(_, value)| value.clone()),
            ),
        }
    }

    /// One round for one project: look for new pull requests, then read
    /// those that are due.
    pub(super) async fn watch_project(
        &self,
        root: &str,
        scheduler: &mut Scheduler,
        runner: &impl Runner,
        turns: &impl Turns,
        now: Instant,
    ) {
        let Ok(manifest) = self.read_manifest_async(root).await else {
            return;
        };
        let mut file = WatchFile::load(root).await;
        let before = serde_json::to_value(&file).ok();
        for look in to_look(&manifest, &file, turns).await {
            if !scheduler.may_look(&look.worktree, now) {
                continue;
            }
            if self
                .look(root, &look, scheduler, runner, &mut file, now)
                .await
            {
                file.looked.extend(look.turns);
            }
        }
        self.close_answered_offers(root, &manifest).await;
        let Ok(manifest) = self.read_manifest_async(root).await else {
            return;
        };
        file.prune(&manifest);
        let host = ProjectHost {
            engine: self,
            root,
            runner,
            bots: review_bots().await,
            file: Mutex::new(file),
            followers: followers(&manifest, root),
        };
        scheduler.tick(&host, now).await;
        let file = host.file.into_inner().expect("watch file");
        if serde_json::to_value(&file).ok() != before {
            file.save(root).await;
        }
    }

    /// Look for the open pull request of a worktree's branch. True when the
    /// look counts for those turns: one that failed or was rate limited is
    /// tried again once the scheduler allows (C3.5). With `gh` missing or
    /// signed out, the chats' pull request triggers pause to say so, and the
    /// next look waits for another turn.
    async fn look(
        &self,
        root: &str,
        look: &Look,
        scheduler: &mut Scheduler,
        runner: &impl Runner,
        file: &mut WatchFile,
        now: Instant,
    ) -> bool {
        let result = gh::find(runner, Path::new(&look.worktree), &look.branch).await;
        scheduler.looked(&look.worktree, &result, now);
        let found = match result {
            Ok(Some(found)) => found,
            Ok(None) => {
                for id in &look.chats {
                    self.unlink_other_branch(root, id, &look.branch).await;
                }
                return true;
            }
            Err(GhError::Missing | GhError::SignedOut) => {
                for id in &look.chats {
                    self.pause_pr_triggers(root, id, Pause::GithubUnavailable)
                        .await;
                }
                return true;
            }
            Err(error) => {
                tracing::debug!(worktree = look.worktree, ?error, "pull request look failed");
                return false;
            }
        };
        let key = watch_key(&found.pr);
        if let Some(kept) = scheduler.link(&found.pr, file.watches.remove(&key)) {
            file.watches.insert(key, kept);
        }
        for id in &look.chats {
            self.link_chat(root, id, &look.branch, &found).await;
        }
        true
    }

    /// The worktree is on `branch`, which has no pull request: a link to
    /// another branch's is no longer this chat's (C3.5).
    async fn unlink_other_branch(&self, root: &str, agent_id: &str, branch: &str) {
        let branch = branch.to_owned();
        self.change_pull_request(root, agent_id, move |current| {
            current.take_if(|pr| pr.branch != branch).map(|_| ())
        })
        .await;
    }

    /// Pause a chat's pull request triggers that are on, for `pause`'s
    /// reason; the comment limit pauses only review triggers.
    async fn pause_pr_triggers(&self, root: &str, agent_id: &str, pause: Pause) {
        let (reason, detail) = reason(pause);
        let changed = self
            .change_triggers(root, agent_id, move |agent| {
                let at_ms = now_ms();
                for stored in &mut agent.triggers {
                    let event = stored.trigger.spec.event;
                    let applies = match reason {
                        PauseReason::CommentLimit => event == TriggerEvent::Review,
                        _ => event.is_pull_request(),
                    };
                    if applies {
                        trigger_state::pause(stored, reason, detail.clone(), at_ms);
                    }
                }
            })
            .await;
        if let Err(error) = changed {
            tracing::warn!(agent = agent_id, %error, "pull request triggers could not pause");
        }
    }

    async fn link_chat(&self, root: &str, agent_id: &str, branch: &str, found: &Found) {
        let Found { pr, url, title } = found.clone();
        let branch = branch.to_owned();
        self.change_pull_request_of(root, agent_id, move |agent| {
            // Answered for this very pull request (it was reopened): stays so.
            let answered = agent.pull_request.as_ref().is_some_and(|old| {
                old.repo == pr.repo && old.link.number == pr.number && old.offer_closed
            });
            agent.pull_request = Some(ChatPullRequest {
                repo: pr.repo,
                branch,
                link: PullRequestLink {
                    number: pr.number,
                    url,
                    title,
                    state: PullRequestState::Open,
                },
                offer_closed: answered || agent.follows_pull_request(),
            });
            Some(())
        })
        .await;
    }

    /// A chat that follows its pull request has had its offer: once per
    /// pull request, even if it stops following.
    async fn close_answered_offers(&self, root: &str, manifest: &Manifest) {
        let answered = chats(manifest).into_iter().filter(|(_, agent)| {
            agent.follows_pull_request()
                && agent
                    .pull_request
                    .as_ref()
                    .is_some_and(|pr| !pr.offer_closed)
        });
        let ids: Vec<String> = answered.map(|(_, agent)| agent.id.clone()).collect();
        for id in ids {
            self.close_pr_offer(root, &id).await;
        }
    }

    /// The person dismissed the offer, or answered it: it isn't made again
    /// for this pull request.
    pub(in crate::engine) async fn close_pr_offer(&self, root: &str, agent_id: &str) {
        self.change_pull_request(root, agent_id, |current| {
            let current = current.as_mut().filter(|pr| !pr.offer_closed)?;
            current.offer_closed = true;
            Some(())
        })
        .await;
    }

    /// Change a chat's pull request; `change` answers `Some` when it changed
    /// something, which then counts as a change to its triggers list.
    async fn change_pull_request(
        &self,
        root: &str,
        agent_id: &str,
        change: impl FnOnce(&mut Option<ChatPullRequest>) -> Option<()> + Send + 'static,
    ) {
        self.change_pull_request_of(root, agent_id, move |agent| change(&mut agent.pull_request))
            .await;
    }

    async fn change_pull_request_of(
        &self,
        root: &str,
        agent_id: &str,
        change: impl FnOnce(&mut AgentEntry) -> Option<()> + Send + 'static,
    ) {
        let changed = self
            .change_triggers(root, agent_id, move |agent| {
                if change(agent).is_some() {
                    agent.trigger_revision += 1;
                }
            })
            .await;
        if let Err(error) = changed {
            tracing::warn!(agent = agent_id, %error, "pull request link could not be saved");
        }
    }
}

/// A worktree to look in.
struct Look {
    worktree: String,
    branch: String,
    /// Its chats without an open pull request of the branch.
    chats: Vec<String>,
    /// The ended turns not looked at yet, recorded once the look counts.
    turns: Vec<(String, String)>,
}

/// The worktrees to look in now: a chat there with no open pull request of
/// its branch ended a turn not looked at yet.
async fn to_look(manifest: &Manifest, file: &WatchFile, turns: &impl Turns) -> Vec<Look> {
    let mut looks = Vec::new();
    for wt in manifest.worktrees.values() {
        let mut look = Look {
            worktree: wt.path.clone(),
            branch: wt.branch.clone(),
            chats: Vec::new(),
            turns: Vec::new(),
        };
        for agent in wt.agents.values() {
            if !agent.mode.is_chat() || linked(agent, &wt.branch) {
                continue;
            }
            look.chats.push(agent.id.clone());
            let Some(turn) = turns.ended(&agent.id).await else {
                continue;
            };
            if file.looked.get(&agent.id) != Some(&turn) {
                look.turns.push((agent.id.clone(), turn));
            }
        }
        if !look.turns.is_empty() {
            looks.push(look);
        }
    }
    looks
}

/// Each registered project is watched by a task of its own, so one whose
/// `gh` is slow or hangs holds up no other (C3.5). A project no longer
/// registered loses its task; one whose task ended gets a new one.
pub(super) async fn run_pr_watch<R, T>(
    engine: Weak<Engine>,
    runner: Arc<R>,
    turns: Arc<T>,
    tick: Duration,
) where
    R: Runner + 'static,
    T: Turns + 'static,
{
    let mut projects: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
    let mut ticks = tokio::time::interval(tick);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let Some(roots) = engine.upgrade().map(|engine| engine.registered_projects()) else {
            break;
        };
        projects.retain(|root, task| {
            let keep = roots.contains(root) && !task.is_finished();
            if !keep {
                task.abort();
            }
            keep
        });
        for root in roots {
            projects.entry(root.clone()).or_insert_with(|| {
                tokio::spawn(watch_one_project(
                    engine.clone(),
                    root,
                    Arc::clone(&runner),
                    Arc::clone(&turns),
                    tick,
                ))
            });
        }
    }
    for task in projects.into_values() {
        task.abort();
    }
}

async fn watch_one_project<R: Runner, T: Turns>(
    engine: Weak<Engine>,
    root: String,
    runner: Arc<R>,
    turns: Arc<T>,
    tick: Duration,
) {
    let mut scheduler = Scheduler::default();
    let mut ticks = tokio::time::interval(tick);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let Some(engine) = engine.upgrade() else {
            break;
        };
        engine
            .watch_project(&root, &mut scheduler, &*runner, &*turns, Instant::now())
            .await;
    }
}

/// The `PATH` the watch runs `gh` on: the login shell's. A debug build takes
/// `PU_PR_WATCH_PATH` instead when it is set, so end-to-end tests can put a
/// stand-in `gh` ahead of a real one; a release build ignores it.
fn gh_path(asked: Option<String>, login: Option<String>) -> Option<String> {
    #[cfg(debug_assertions)]
    if asked.is_some() {
        return asked;
    }
    #[cfg(not(debug_assertions))]
    if asked.is_some() {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| tracing::warn!("PU_PR_WATCH_PATH is ignored in a release build"));
    }
    login
}

/// The owner's allowed review bots, from `~/.pu/agent-settings.yaml`.
async fn review_bots() -> Vec<String> {
    tokio::task::spawn_blocking(pu_core::config::load_global_agent_settings)
        .await
        .ok()
        .and_then(Result::ok)
        .map(|settings| settings.review_bots)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
