//! One read per pull request however many chats follow it, about every two
//! minutes, and only while a chat that isn't suspended wants it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::PrReading;
use super::evaluate::{self, Occurrence, WatchState, evaluate};
use super::gh::{GhError, PrRef};
use super::policy::{CommentStreak, NextRead, Pause, ReadHealth};

/// A chat linked to a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Follower {
    pub agent_id: String,
    pub pr: PrRef,
    /// Its project root, where `gh` runs: unlike a worktree it can't vanish,
    /// and the queries name the repository.
    pub root: PathBuf,
    /// Wants reads: not suspended, and has an enabled pull request trigger
    /// that isn't paused, or an open offer.
    pub active: bool,
}

/// What the watch needs from the daemon.
pub(crate) trait Host: Send + Sync {
    fn followers(&self) -> Vec<Follower>;
    fn read(
        &self,
        root: &Path,
        pr: &PrRef,
    ) -> impl Future<Output = Result<PrReading, GhError>> + Send;
    /// A reading arrived: the chats linked to `pr` show its title and state.
    fn observed(&self, pr: &PrRef, reading: &PrReading) -> impl Future<Output = ()> + Send;
    /// Hand a chat the occurrences of one reading, delivered as one wake.
    fn publish(
        &self,
        agent_id: &str,
        occurrences: Vec<Occurrence>,
    ) -> impl Future<Output = ()> + Send;
    /// Pause a chat's pull request triggers.
    fn pause(&self, agent_id: &str, pause: Pause) -> impl Future<Output = ()> + Send;
    fn load(&self, pr: &PrRef) -> Option<StoredWatch>;
    fn save(&self, pr: &PrRef, watch: &StoredWatch);
}

/// A pull request's watch as persisted, so a restart repeats nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredWatch {
    state: Option<WatchState>,
    /// The chats the last reading was delivered to. Any other chat (newly
    /// following, or resumed) gets the current state once instead of changes.
    delivered_to: BTreeSet<String>,
    streaks: BTreeMap<String, CommentStreak>,
}

impl StoredWatch {
    /// Stop counting `chats` as up to date, so each gets the current state
    /// when it follows again. Whether anything changed.
    fn forget(&mut self, chats: &[&str]) -> bool {
        let before = self.delivered_to.len();
        self.delivered_to.retain(|id| !chats.contains(&id.as_str()));
        self.streaks.retain(|id, _| !chats.contains(&id.as_str()));
        self.delivered_to.len() != before
    }
}

/// When each pull request is next due and how its reads are going. Lost on
/// restart, which only means one read straight away.
#[derive(Default)]
pub(crate) struct Scheduler {
    due: HashMap<PrRef, Instant>,
    health: HashMap<PrRef, ReadHealth>,
}

impl Scheduler {
    /// A chat's branch was linked to the open pull request `pr`. A watch that
    /// saw it merged or closed (it was reopened) starts afresh.
    pub(crate) fn link(&mut self, host: &impl Host, pr: &PrRef) {
        let closed = host
            .load(pr)
            .and_then(|watch| watch.state)
            .is_some_and(|state| state.closed());
        if closed {
            host.save(pr, &StoredWatch::default());
            self.due.remove(pr);
            self.health.remove(pr);
        }
    }

    /// Read every pull request that is due and wanted, and deliver what
    /// changed.
    pub(crate) async fn tick(&mut self, host: &impl Host, now: Instant) {
        let mut groups: BTreeMap<PrRef, (Vec<Follower>, Vec<String>)> = BTreeMap::new();
        for follower in host.followers() {
            let (active, idle) = groups.entry(follower.pr.clone()).or_default();
            if follower.active {
                active.push(follower);
            } else {
                idle.push(follower.agent_id);
            }
        }
        let wanted = |pr: &PrRef| groups.get(pr).is_some_and(|(active, _)| !active.is_empty());
        self.due.retain(|pr, _| wanted(pr));
        self.health.retain(|pr, _| wanted(pr));

        for (pr, (chats, idle)) in &groups {
            if !idle.is_empty() {
                let idle: Vec<&str> = idle.iter().map(String::as_str).collect();
                if let Some(mut stored) = host.load(pr)
                    && stored.forget(&idle)
                {
                    host.save(pr, &stored);
                }
            }
            if chats.is_empty() || self.due.get(pr).is_some_and(|due| *due > now) {
                continue;
            }
            let mut stored = host.load(pr).unwrap_or_default();
            if stored.state.as_ref().is_some_and(WatchState::closed) {
                continue;
            }
            let result = host.read(&chats[0].root, pr).await;
            match self.health.entry(pr.clone()).or_default().record(&result) {
                NextRead::After(wait) => {
                    self.due.insert(pr.clone(), now + wait);
                }
                NextRead::Pause(pause) => {
                    self.due.remove(pr);
                    for chat in chats {
                        host.pause(&chat.agent_id, pause.clone()).await;
                    }
                }
            }
            let Ok(reading) = result else { continue };
            host.observed(pr, &reading).await;
            deliver(host, pr, chats, &mut stored, &reading).await;
        }
    }
}

async fn deliver(
    host: &impl Host,
    pr: &PrRef,
    chats: &[Follower],
    stored: &mut StoredWatch,
    reading: &PrReading,
) {
    let (changes, state) = evaluate(stored.state.as_ref(), reading);
    let mut current = None;
    for chat in chats {
        let id = &chat.agent_id;
        let known = stored.state.is_some() && stored.delivered_to.contains(id);
        let wake = if known {
            changes.clone()
        } else {
            current
                .get_or_insert_with(|| evaluate::current(&state, reading))
                .clone()
        };
        let limit = stored.streaks.entry(id.clone()).or_default().record(&wake);
        if !wake.is_empty() {
            host.publish(id, wake).await;
        }
        if let Some(pause) = limit {
            host.pause(id, pause).await;
        }
    }
    stored.state = Some(state);
    stored.delivered_to = chats.iter().map(|c| c.agent_id.clone()).collect();
    stored
        .streaks
        .retain(|id, _| stored.delivered_to.contains(id));
    host.save(pr, stored);
}

#[cfg(test)]
mod tests;
