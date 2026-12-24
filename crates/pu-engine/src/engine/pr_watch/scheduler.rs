//! One read per pull request however many chats follow it, about every two
//! minutes, and only while a chat that isn't suspended wants it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{DateTime, Utc};
use pu_core::types::TriggerEvent;
use serde::{Deserialize, Serialize};

use super::PrReading;
use super::evaluate::{self, Occurrence, WatchState, evaluate};
use super::gh::{GhError, PrRef};
use super::policy::{NextRead, Pause, READ_INTERVAL, ReadHealth, WakeStreak};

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
    /// The pull request events it has a trigger on for. Empty for a chat
    /// that only shows the offer: that isn't being told anything (C3.5).
    pub follows: BTreeSet<TriggerEvent>,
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
    /// False when it kept nothing (it was suspended since, or saving failed):
    /// it then gets the current state, once, from a later reading.
    fn publish(
        &self,
        agent_id: &str,
        occurrences: Vec<Occurrence>,
    ) -> impl Future<Output = bool> + Send;
    /// The ID of the person's last message in a chat, if it is known.
    fn last_message(&self, agent_id: &str) -> impl Future<Output = Option<String>> + Send;
    /// Pause a chat's pull request triggers.
    fn pause(&self, agent_id: &str, pause: Pause) -> impl Future<Output = ()> + Send;
    fn load(&self, pr: &PrRef) -> Option<StoredWatch>;
    fn save(&self, pr: &PrRef, watch: &StoredWatch);
    /// Write what was saved so far where a restart finds it.
    fn persist(&self) -> impl Future<Output = ()> + Send;
    /// The wall clock, comparable with GitHub's times.
    fn now(&self) -> DateTime<Utc>;
}

/// A pull request's watch as persisted, so a restart repeats nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredWatch {
    state: Option<WatchState>,
    /// The chats the last reading was delivered to, with the events each
    /// followed then. Any other chat (resumed, or newly following), or one
    /// that follows an event it didn't then, gets the current state once
    /// instead of changes (C3.5).
    delivered_to: BTreeMap<String, BTreeSet<TriggerEvent>>,
    /// When each chat that isn't told was first seen following (resumed, or
    /// newly following): reviews and comments made since reach it, but not
    /// those made before, while it was away (C3.5).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    joined: BTreeMap<String, DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    wakes: BTreeMap<String, WakeStreak>,
}

impl StoredWatch {
    /// It saw the pull request merged or closed: nothing more is read,
    /// unless a chat must still be told.
    pub(crate) fn is_closed(&self) -> bool {
        self.state.as_ref().is_some_and(WatchState::closed)
    }

    fn reopen(&mut self) {
        if let Some(state) = &mut self.state {
            state.reopen();
        }
    }

    /// `chat` has had every event it follows: it gets changes, not the
    /// current state.
    fn told(&self, chat: &Follower) -> bool {
        self.state.is_some()
            && self
                .delivered_to
                .get(&chat.agent_id)
                .is_some_and(|had| chat.follows.is_subset(had))
    }

    /// Stop counting `chats` as up to date, so each gets the current state
    /// when it follows again. Whether anything changed.
    fn forget(&mut self, chats: &[&str]) -> bool {
        let before = (self.delivered_to.len(), self.joined.len());
        self.delivered_to
            .retain(|id, _| !chats.contains(&id.as_str()));
        self.joined.retain(|id, _| !chats.contains(&id.as_str()));
        self.wakes.retain(|id, _| !chats.contains(&id.as_str()));
        (self.delivered_to.len(), self.joined.len()) != before
    }

    /// Note when each chat in `chats` that isn't told was first seen
    /// following. Whether anything changed.
    fn note_joined(&mut self, chats: &[Follower], now: DateTime<Utc>) -> bool {
        let mut changed = false;
        for chat in chats {
            if !chat.follows.is_empty()
                && !self.told(chat)
                && !self.delivered_to.contains_key(&chat.agent_id)
                && !self.joined.contains_key(&chat.agent_id)
            {
                self.joined.insert(chat.agent_id.clone(), now);
                changed = true;
            }
        }
        changed
    }
}

/// When each pull request is next due and how its reads are going. Lost on
/// restart, which only means one read straight away.
#[derive(Default)]
pub(crate) struct Scheduler {
    due: HashMap<PrRef, Instant>,
    health: HashMap<PrRef, ReadHealth>,
    /// Worktrees whose last look failed: when the next may run, and how
    /// looks there are going.
    looks: HashMap<String, (Instant, ReadHealth)>,
}

impl Scheduler {
    /// Whether a look in `worktree` may run now: one that failed waits the
    /// read interval, longer under rate limits (C3.5).
    pub(crate) fn may_look(&self, worktree: &str, now: Instant) -> bool {
        self.looks.get(worktree).is_none_or(|(due, _)| *due <= now)
    }

    /// Count a look's outcome in `worktree`.
    pub(crate) fn looked<T>(&mut self, worktree: &str, result: &Result<T, GhError>, now: Instant) {
        if !matches!(result, Err(GhError::RateLimited | GhError::Failed(_))) {
            self.looks.remove(worktree);
            return;
        }
        let (due, health) = self
            .looks
            .entry(worktree.to_owned())
            .or_insert_with(|| (now, ReadHealth::default()));
        *due = now
            + match health.record(result) {
                NextRead::After(wait) => wait,
                NextRead::Pause(_) => READ_INTERVAL,
            };
    }

    /// A chat's branch was linked to the open pull request `pr`. A watch that
    /// saw it merged or closed (it was reopened) is kept with only that
    /// cleared: what each chat was told stays, so only real changes are told
    /// (C3.5a). It is read straight away. Answers the stored watch to keep.
    pub(crate) fn link(
        &mut self,
        pr: &PrRef,
        mut watch: Option<StoredWatch>,
    ) -> Option<StoredWatch> {
        if let Some(stored) = watch.as_mut().filter(|stored| stored.is_closed()) {
            stored.reopen();
            self.due.remove(pr);
            self.health.remove(pr);
        }
        watch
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
            let mut stored = host.load(pr).unwrap_or_default();
            let idle: Vec<&str> = idle.iter().map(String::as_str).collect();
            let forgot = stored.forget(&idle);
            // Every tick, not only when a read is due: the time a chat came
            // back is what keeps out reviews made while it was away. Counted
            // from a read interval earlier, since this tick may notice it a
            // while after and GitHub's clock isn't ours: a review from just
            // before it followed may be told, one from a long absence isn't.
            let back = host.now() - chrono::TimeDelta::from_std(READ_INTERVAL).expect("short");
            if forgot | stored.note_joined(chats, back) {
                host.save(pr, &stored);
            }
            if chats.is_empty() || self.due.get(pr).is_some_and(|due| *due > now) {
                continue;
            }
            // Closed: read once more only for a chat that must still hear it.
            let untold = chats
                .iter()
                .any(|chat| !chat.follows.is_empty() && !stored.told(chat));
            if stored.is_closed() && !untold {
                continue;
            }
            let result = host.read(&chats[0].root, pr).await;
            match self.health.entry(pr.clone()).or_default().record(&result) {
                NextRead::After(wait) => {
                    self.due.insert(pr.clone(), now + wait);
                }
                NextRead::Pause(pause) => {
                    // Paused chats stop wanting reads; one still waiting on an
                    // offer is read again after the usual interval.
                    self.due.insert(pr.clone(), now + READ_INTERVAL);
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
    let mut delivered_to = BTreeMap::new();
    let mut handed = false;
    for chat in chats {
        let id = &chat.agent_id;
        // Showing the offer isn't being told: it hears the state once it follows.
        if chat.follows.is_empty() {
            continue;
        }
        let wake = if stored.told(chat) {
            changes.clone()
        } else {
            let mut wake = current
                .get_or_insert_with(|| evaluate::current(&state, reading))
                .clone();
            // And what changed since: all of it for a chat told last time
            // (it follows one event more); for one that is back, or new,
            // only reviews and comments made since it came.
            let told_before = stored.delivered_to.contains_key(id);
            let joined = stored.joined.get(id);
            for change in &changes {
                let since = match change.made {
                    None => true,
                    Some(_) if told_before => true,
                    Some(made) => joined.is_some_and(|joined| made >= *joined),
                };
                if since && !wake.iter().any(|had| had.key == change.key) {
                    wake.push(change.clone());
                }
            }
            wake
        };
        if !wake.is_empty() {
            if !host.publish(id, wake.clone()).await {
                continue;
            }
            handed = true;
        }
        delivered_to.insert(id.clone(), chat.follows.clone());
        // What it has no trigger for wakes nobody.
        if !wake.iter().any(|had| chat.follows.contains(&had.event)) {
            continue;
        }
        let message = host.last_message(id).await;
        if let Some(pause) = stored.wakes.entry(id.clone()).or_default().record(message) {
            host.pause(id, pause).await;
        }
    }
    stored.state = Some(state);
    stored.delivered_to = delivered_to;
    stored
        .joined
        .retain(|id, _| !stored.delivered_to.contains_key(id));
    stored
        .wakes
        .retain(|id, _| stored.delivered_to.contains_key(id));
    host.save(pr, stored);
    // A chat was handed something: written now, not at the end of the round,
    // so a restart before then doesn't tell it again under a new key.
    if handed {
        host.persist().await;
    }
}

#[cfg(test)]
mod tests;
