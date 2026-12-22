//! A signed policy spreads by itself (V9).
//!
//! - **On an open session** the two machines carry the hub link's policy
//!   lines (`policy_available`, `policy_get`, `policy`) on the session's
//!   control channel, after the hello. The hellos say where each policy
//!   stands; the machine with the lower one asks for the other's. A machine
//!   that takes a new policy says so on every session it has, which offers
//!   the policy on and tells the sender it arrived.
//! - **With no session**, [`run`] opens one to each machine in the roster
//!   not known to hold this policy: after a change, and once each when the
//!   daemon starts. It retries with a growing wait, and at once after a
//!   wake, new interface addresses or a new peer address. Nothing is dialled
//!   once every machine is known to be current.
//! - The receiver's checks decide (C19): a machine can withhold a policy but
//!   never forge one, roll one back or drop a revocation.
//! - Two admins who sign at the same time make two policies of which neither
//!   replaces the other. Each side then sends the other its own, notes the
//!   conflict and enforces both policies' revocations
//!   ([`pu_core::mesh::store::MeshStore::note_conflict`]).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::StreamExt as _;
use pu_core::mesh::policy::{Envelope, Rank, Standing};
use pu_core::mesh::root::MemberKind;
use tokio::io::AsyncWrite;
use tokio::sync::{Notify, mpsc};

use super::link::Control;
use super::peer::{Closing, write_json};
use crate::engine::Engine;
use crate::engine_state::codes::PEER_BUSY;

/// Policies that taught this machine nothing, before the session closes.
const STRIKES: u32 = 8;
/// Machines dialled at once.
const DIALS: usize = 8;
/// One dial, over every address the machine has.
const DIAL_DEADLINE: Duration = Duration::from_secs(15);
/// The longest wait between two tries, in seconds.
const LONGEST_WAIT: u64 = 15 * 60;

/// What a policy from another machine did here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Learned {
    /// It is in force now.
    Applied,
    /// It conflicts with the one in force: noted for the first time.
    Conflict,
    /// Refused, or nothing new.
    Nothing,
}

/// Which policy each machine is known to hold, by what it last said.
#[derive(Default)]
pub struct Spread {
    known: Mutex<HashMap<String, Rank>>,
    retry: Arc<Notify>,
}

impl Spread {
    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<String, Rank>> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `member` said its policy stands at `rank`.
    pub(crate) fn note(&self, member: &str, rank: Rank) {
        self.known().insert(member.to_string(), rank);
    }

    /// Check every machine again, except one with a session open: that one
    /// says what it holds as it changes.
    fn forget(&self, engine: &Engine) {
        let open: Vec<String> = engine
            .mesh_sessions()
            .list()
            .into_iter()
            .map(|session| session.member_id)
            .collect();
        self.known().retain(|member, _| open.contains(member));
    }

    /// Dial the machines still behind now: an address was added.
    pub(crate) fn retry_now(&self) {
        self.retry.notify_one();
    }

    /// The machines in the roster, not revoked, that aren't known to hold
    /// the policy in force here.
    pub(crate) fn behind(&self, engine: &Engine) -> Vec<String> {
        let (Some(policy), Ok(identity)) = (engine.mesh_policy(), engine.mesh_identity()) else {
            return Vec::new();
        };
        let known = self.known();
        policy
            .members
            .iter()
            .filter(|m| m.kind == MemberKind::Computer && m.id != identity.me.member_id)
            .filter(|m| !policy.is_revoked(&m.id, &m.cert_serial))
            .filter(|m| known.get(&m.id).is_none_or(|rank| *rank < policy.rank()))
            .map(|m| m.id.clone())
            .collect()
    }
}

/// Whether to ask for the policy standing at `theirs`: it is newer, or a
/// different one of the same rank, and not the conflict already noted.
pub(crate) fn wanted(engine: &Engine, theirs: &Standing) -> bool {
    let ours = engine.mesh_standing();
    (theirs.rank > ours.rank || theirs.forks_from(&ours))
        && (theirs.digest.is_empty() || !engine.is_noted_conflict(&theirs.digest))
}

/// The first policy line of a hub link, after the hellos: ask for the
/// other side's policy, offer ours, or nothing when they are the same.
pub(crate) fn greeting(engine: &Engine, theirs: &Standing) -> Option<Control> {
    if wanted(engine, theirs) {
        return Some(Control::PolicyGet);
    }
    let ours = engine.mesh_standing();
    (theirs.rank < ours.rank).then_some(Control::PolicyAvailable { policy: ours })
}

/// Take a policy that came over a session or a link. The answer, for a
/// conflict just noted, is our own policy, so the other side notes it too.
pub(crate) async fn take(engine: &Arc<Engine>, envelope: Envelope) -> (Learned, Option<Control>) {
    let applying = engine.clone();
    // A task of its own: the session may end part way (this very policy can
    // close it), and what the policy revokes must still all take effect.
    let learned = tokio::spawn(async move { applying.learn_mesh_policy(&envelope).await })
        .await
        .unwrap_or(Learned::Nothing);
    let answer = (learned == Learned::Conflict)
        .then(|| engine.mesh_envelope())
        .flatten()
        .map(|envelope| Control::Policy { envelope });
    (learned, answer)
}

/// How [`converse`] ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The control channel closed.
    Closed,
    /// The other side is closing the session, for this reason.
    Notice(String),
    /// `stop` finished, with what it answered.
    Stopped(Option<String>),
}

/// One session's policy exchange, as one side sees it.
struct Talk {
    member: String,
    /// Where the other side's policy stands, by what it last said.
    theirs: Standing,
    /// The last of theirs we asked for: it is asked for once.
    asked: Option<Standing>,
    /// That ask has no answer yet.
    waiting: bool,
    /// The last of ours we sent: it is sent once, however often asked.
    sent: Option<Standing>,
    /// What we last said we hold.
    said: Standing,
    strikes: u32,
}

impl Talk {
    fn ask(&mut self, engine: &Engine) -> Option<Control> {
        if self.asked.as_ref() == Some(&self.theirs) || !wanted(engine, &self.theirs) {
            return None;
        }
        self.asked = Some(self.theirs.clone());
        self.waiting = true;
        Some(Control::PolicyGet)
    }

    fn send(&mut self, engine: &Engine) -> Option<Control> {
        let ours = engine.mesh_standing();
        if self.sent.as_ref() == Some(&ours) {
            return None;
        }
        let envelope = engine.mesh_envelope()?;
        self.sent = Some(ours);
        Some(Control::Policy { envelope })
    }

    async fn heard(&mut self, engine: &Arc<Engine>, control: Control) -> Option<Control> {
        match control {
            Control::PolicyAvailable { policy } => {
                engine.mesh_spread().note(&self.member, policy.rank);
                self.theirs = policy;
                self.ask(engine)
            }
            Control::PolicyGet => self.send(engine),
            Control::Policy { envelope } => {
                // Asked for, but another machine was faster: no strike.
                let late = self.waiting && !wanted(engine, &self.theirs);
                self.waiting = false;
                match take(engine, envelope).await.0 {
                    Learned::Applied => None,
                    Learned::Conflict => self.send(engine),
                    Learned::Nothing => {
                        self.strikes += u32::from(!late);
                        None
                    }
                }
            }
            _ => None,
        }
    }

    /// Our policy may have changed: say what we hold now.
    fn changed(&mut self, engine: &Engine) -> Option<Control> {
        let ours = engine.mesh_standing();
        if ours == self.said {
            return None;
        }
        self.said = ours.clone();
        Some(Control::PolicyAvailable { policy: ours })
    }
}

/// Exchange policies with `member` on its session's control channel, after
/// the hellos that said `ours` and `theirs`, until the channel closes or
/// `stop` finishes. Dropping it part way loses at most this exchange.
pub(crate) async fn converse<W: AsyncWrite + Unpin>(
    engine: Weak<Engine>,
    member: &str,
    ours: Standing,
    theirs: Standing,
    lines: &mut mpsc::Receiver<String>,
    write: &mut W,
    stop: impl Future<Output = Option<String>>,
) -> End {
    tokio::pin!(stop);
    let mut talk = Talk {
        member: member.to_string(),
        theirs,
        asked: None,
        waiting: false,
        sent: None,
        said: ours,
        strikes: 0,
    };
    let (mut changes, mut say) = {
        let Some(engine) = engine.upgrade() else {
            return End::Closed;
        };
        engine.mesh_spread().note(member, talk.theirs.rank);
        let mut changes = engine.mesh_changes();
        // A change between our hello and now is still to be said.
        changes.mark_changed();
        (changes, talk.ask(&engine))
    };
    let mut listening = true;
    loop {
        if let Some(control) = say.take()
            && write_json(write, &control).await.is_err()
        {
            return End::Closed;
        }
        say = tokio::select! {
            code = &mut stop => return End::Stopped(code),
            line = lines.recv() => {
                let Some(line) = line else { return End::Closed };
                if !listening {
                    continue;
                }
                match serde_json::from_str::<Control>(line.trim()) {
                    Ok(control) => {
                        let Some(engine) = engine.upgrade() else { return End::Closed };
                        let say = talk.heard(&engine, control).await;
                        if talk.strikes >= STRIKES {
                            listening = false;
                            tracing::warn!(member, "closing its sessions: it keeps sending mesh policies this machine refuses");
                            engine.mesh_sessions().close_member(member, PEER_BUSY);
                        }
                        say
                    }
                    Err(_) => match Closing::parse(&line) {
                        Some(notice) => return End::Notice(notice.code),
                        None => None,
                    },
                }
            }
            changed = changes.changed() => {
                let (Ok(()), Some(engine)) = (changed, engine.upgrade()) else {
                    return End::Closed;
                };
                talk.changed(&engine)
            }
        };
    }
}

/// How long until the next try: 1 s, doubling to [`LONGEST_WAIT`], with
/// equal jitter.
fn backoff(attempt: u32) -> Duration {
    let half = (1u64 << attempt.min(10)).min(LONGEST_WAIT) * 500;
    Duration::from_millis(half + rand::random_range(0..=half))
}

/// Bring every machine to this one's policy while the engine lives.
pub(crate) async fn run(engine: Weak<Engine>) {
    let mut attempt = 0u32;
    let mut current = Rank::default();
    loop {
        let Some(strong) = engine.upgrade() else {
            return;
        };
        let retry = strong.mesh_spread().retry.clone();
        let mut changes = strong.mesh_changes();
        let generation = *changes.borrow_and_update();
        let rank = strong.mesh_policy_rank();
        if rank != current {
            current = rank;
            attempt = 0;
            // Open sessions carry it first, and jitter keeps the machines
            // that learned it together from all dialling at once.
            tokio::time::sleep(backoff(0)).await;
        }
        let behind = strong.mesh_spread().behind(&strong);
        let wait = if behind.is_empty() {
            attempt = 0;
            None
        } else {
            dial(&strong, behind).await;
            let wait = backoff(attempt);
            attempt = attempt.saturating_add(1);
            Some(wait)
        };
        drop(strong);
        let woken = tokio::select! {
            woken = super::link::wait_to_retry(&mut changes, wait) => woken,
            () = retry.notified() => {
                attempt = 0;
                false
            }
        };
        if woken && *changes.borrow() == generation {
            // A wake or new addresses, not a change: what the others hold
            // may have moved on while this machine was away.
            attempt = 0;
            if let Some(engine) = engine.upgrade() {
                engine.mesh_spread().forget(&engine);
            }
        }
    }
}

/// Open a session to each of `members`: the hello says which policy each
/// holds, and the exchange on the session does the rest.
async fn dial(engine: &Arc<Engine>, members: Vec<String>) {
    futures_util::stream::iter(members)
        .map(|member| {
            let engine = engine.clone();
            async move {
                let route = engine.mesh_route(&member);
                match tokio::time::timeout(DIAL_DEADLINE, route).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => {
                        tracing::debug!(member, %error, "could not hand a policy on yet");
                    }
                    Err(_) => {
                        tracing::debug!(member, "could not hand a policy on yet: no answer");
                    }
                }
            }
        })
        .buffer_unordered(DIALS)
        .collect::<()>()
        .await;
}

#[cfg(test)]
#[path = "spread_tests.rs"]
mod tests;
