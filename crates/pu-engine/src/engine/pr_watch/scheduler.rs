//! One read per pull request however many chats follow it, about every two
//! minutes, and only while a chat that isn't suspended wants it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::PrReading;
use super::evaluate::{Occurrence, WatchState, evaluate};
use super::gh::{GhError, PrRef};
use super::policy::{CommentStreak, NextRead, Pause, ReadHealth};

/// A chat that wants its pull request read: it has an enabled pull request
/// trigger that isn't paused, or an open offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Follower {
    pub agent_id: String,
    pub pr: PrRef,
    /// Its worktree, where `gh` runs.
    pub cwd: PathBuf,
    pub suspended: bool,
}

/// What the watch needs from the daemon.
pub(crate) trait Host: Send + Sync {
    fn followers(&self) -> Vec<Follower>;
    fn read(
        &self,
        cwd: &Path,
        pr: &PrRef,
    ) -> impl Future<Output = Result<PrReading, GhError>> + Send;
    /// Hand a chat the occurrences of one reading, delivered as one wake.
    fn publish(&self, agent_id: &str, occurrences: Vec<Occurrence>);
    /// Pause a chat's pull request triggers.
    fn pause(&self, agent_id: &str, pause: Pause);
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

/// When each pull request is next due and how its reads are going. Lost on
/// restart, which only means one read straight away.
#[derive(Default)]
pub(crate) struct Scheduler {
    due: HashMap<PrRef, Instant>,
    health: HashMap<PrRef, ReadHealth>,
}

impl Scheduler {
    /// Read every pull request that is due and wanted, and deliver what
    /// changed.
    pub(crate) async fn tick(&mut self, host: &impl Host, now: Instant) {
        let mut groups: BTreeMap<PrRef, Vec<Follower>> = BTreeMap::new();
        for follower in host.followers().into_iter().filter(|f| !f.suspended) {
            groups
                .entry(follower.pr.clone())
                .or_default()
                .push(follower);
        }
        self.due.retain(|pr, _| groups.contains_key(pr));
        self.health.retain(|pr, _| groups.contains_key(pr));

        for (pr, chats) in &groups {
            if self.due.get(pr).is_some_and(|due| *due > now) {
                continue;
            }
            let mut stored = host.load(pr).unwrap_or_default();
            if stored.state.as_ref().is_some_and(WatchState::closed) {
                continue;
            }
            let result = host.read(&chats[0].cwd, pr).await;
            match self.health.entry(pr.clone()).or_default().record(&result) {
                NextRead::After(wait) => {
                    self.due.insert(pr.clone(), now + wait);
                }
                NextRead::Pause(pause) => {
                    self.due.remove(pr);
                    for chat in chats {
                        host.pause(&chat.agent_id, pause.clone());
                    }
                }
            }
            let Ok(reading) = result else { continue };
            self.deliver(host, pr, chats, &mut stored, &reading);
        }
    }

    fn deliver(
        &self,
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
                    .get_or_insert_with(|| evaluate(None, reading).0)
                    .clone()
            };
            let limit = stored.streaks.entry(id.clone()).or_default().record(&wake);
            if !wake.is_empty() {
                host.publish(id, wake);
            }
            if let Some(pause) = limit {
                host.pause(id, pause);
            }
        }
        stored.state = Some(state);
        stored.delivered_to = chats.iter().map(|c| c.agent_id.clone()).collect();
        stored
            .streaks
            .retain(|id, _| stored.delivered_to.contains(id));
        host.save(pr, stored);
    }
}

#[cfg(test)]
mod tests;
