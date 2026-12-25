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
//! - **An admin signs past releases' preset grants again** (MESH-LOAD) only after
//!   such a round, once it has caught up ([`Spread::caught_up`]), or after
//!   [`CATCH_UP_LIMIT`].
//! - The receiver's checks decide (C19): a machine can withhold a policy but
//!   never forge one, roll one back or drop a revocation.
//! - Two admins who sign at the same time make two policies of which neither
//!   replaces the other. Each machine that meets both notes the conflict and
//!   enforces both policies' revocations
//!   ([`pu_core::mesh::store::MeshStore::note_conflict`]). In a mesh with
//!   added admins it also holds the other's signed entries beside its policy
//!   and hands them on ([`pu_core::mesh::admins`]). The one holding
//!   the lower version sends it unasked, as it only looks old to the other
//!   ([`rival`]).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::StreamExt as _;
use pu_core::mesh::policy::{Envelope, Policy, Rank, RosterEntry, Standing};
use pu_core::mesh::root::MemberKind;
use tokio::io::AsyncWrite;
use tokio::sync::{Notify, mpsc};

use super::link::{Control, Line};
use super::peer::{Closing, write_json};
use crate::engine::Engine;
use crate::engine_state::codes::PEER_BUSY;

/// Policies that taught this machine nothing, before the session closes.
const STRIKES: u32 = 8;
/// Machines dialled at once.
const DIALS: usize = 8;
/// One dial, over every address the machine has.
const DIAL_DEADLINE: Duration = Duration::from_secs(15);
/// How long an admin that [may stop waiting](Spread::may_stop_waiting)
/// waits to catch up before it signs past releases' preset grants again all the
/// same, so a hub or another admin that is gone, or a machine that says it
/// holds a newer policy and never sends it, can't hold that up for ever. A
/// policy it missed then makes a conflict, which still enforces every
/// revocation.
const CATCH_UP_LIMIT: Duration = Duration::from_secs(10 * 60);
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
    known: Mutex<HashMap<String, Standing>>,
    retry: Arc<Notify>,
}

impl Spread {
    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<String, Standing>> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `member` said where its policy stands.
    pub(crate) fn note(&self, member: &str, standing: &Standing) {
        self.known().insert(member.to_string(), standing.clone());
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
    /// the policy in force here. One that holds a policy noted here as a
    /// conflict isn't behind: only a new signature moves it.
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
            .filter(|m| {
                known.get(&m.id).is_none_or(|theirs| {
                    theirs.rank < policy.rank() && !engine.is_noted_conflict(&theirs.digest)
                })
            })
            .map(|m| m.id.clone())
            .collect()
    }

    /// Whether this machine holds the newest policy it can find out about:
    /// another machine has said where its policy stands, the hub (if there
    /// is one) and every other admin too, and none holds one to ask for.
    /// True with no other machine in the mesh. [`run`] asks after each round
    /// of dials, so every machine has had its chance to answer.
    pub(crate) fn caught_up(&self, engine: &Engine) -> bool {
        let Some((policy, me)) = in_force(engine) else {
            return false;
        };
        if others(&policy, &me).next().is_none() {
            return true;
        }
        let known = self.known();
        if let Some(hub) = &policy.hub
            && *hub != me
            && !known.contains_key(hub)
        {
            return false;
        }
        // Any other machine may be as stale as this one; an admin away may
        // hold a policy nobody else has seen.
        if others(&policy, &me).any(|m| m.admin && !known.contains_key(&m.id)) {
            return false;
        }
        let heard: Vec<&Standing> = others(&policy, &me)
            .filter_map(|m| known.get(&m.id))
            .collect();
        !heard.is_empty() && !heard.iter().any(|theirs| wanted(engine, theirs))
    }

    /// Whether an admin that can't catch up may sign all the same after
    /// [`CATCH_UP_LIMIT`]: another machine has answered, or no other admin
    /// could have signed what it missed. Any other may only be offline:
    /// signing then could make a conflict with nobody's change but its own.
    fn may_stop_waiting(&self, engine: &Engine) -> bool {
        let Some((policy, me)) = in_force(engine) else {
            return false;
        };
        let known = self.known();
        others(&policy, &me).any(|m| known.contains_key(&m.id))
            || !others(&policy, &me).any(|m| m.admin)
    }
}

/// The policy in force here, and this machine's member ID.
fn in_force(engine: &Engine) -> Option<(Arc<Policy>, String)> {
    let me = engine.mesh_identity().ok()?.me.member_id.clone();
    Some((engine.mesh_policy()?, me))
}

/// The other machines in the roster, not revoked. Phones are none: they
/// don't say where a policy stands.
fn others<'a>(policy: &'a Policy, me: &'a str) -> impl Iterator<Item = &'a RosterEntry> {
    policy
        .members
        .iter()
        .filter(move |m| m.kind == MemberKind::Computer && m.id != me)
        .filter(move |m| !policy.is_revoked(&m.id, &m.cert_serial))
}

/// Whether to ask for the policy standing at `theirs`: it is newer, or a
/// different one of the same rank, and not a conflict already noted.
pub(crate) fn wanted(engine: &Engine, theirs: &Standing) -> bool {
    let ours = engine.mesh_standing();
    (theirs.rank > ours.rank || theirs.forks_from(&ours))
        && !engine.is_noted_conflict(&theirs.digest)
}

/// Whether the other side holds a policy noted here as a conflict and
/// ranked above ours. To it ours only looks old, so it never asks: ours is
/// sent unasked, or its machines would never learn what ours revokes.
fn rival(engine: &Engine, theirs: &Standing) -> bool {
    theirs.rank > engine.mesh_standing().rank && engine.is_noted_conflict(&theirs.digest)
}

/// A hub link's answer to where the other side's policy stands: ask for
/// it, or send ours when it is a [`rival`].
pub(crate) fn reply(engine: &Engine, theirs: &Standing) -> Option<Control> {
    if wanted(engine, theirs) {
        return Some(Control::PolicyGet);
    }
    to_rival(engine, theirs)
}

/// Ours, when the other side's is a [`rival`].
fn to_rival(engine: &Engine, theirs: &Standing) -> Option<Control> {
    let envelope = rival(engine, theirs).then(|| engine.mesh_envelope())??;
    Some(Control::Policy { envelope })
}

/// The first policy line of a hub link, after the hellos: [`reply`], else
/// offer ours, or nothing when they are the same.
pub(crate) fn greeting(engine: &Engine, theirs: &Standing) -> Option<Control> {
    if let Some(reply) = reply(engine, theirs) {
        return Some(reply);
    }
    let ours = engine.mesh_standing();
    (theirs.rank < ours.rank).then_some(Control::PolicyAvailable { policy: ours })
}

/// Take a policy that came over a session or a link.
pub(crate) async fn take(engine: &Arc<Engine>, envelope: Envelope) -> Learned {
    let applying = engine.clone();
    // A task of its own: the session may end part way (this very policy can
    // close it), and what the policy revokes must still all take effect.
    tokio::spawn(async move { applying.learn_mesh_policy(&envelope).await })
        .await
        .unwrap_or(Learned::Nothing)
}

/// [`take`] on a hub link, with the answer: ours, when what came is a
/// [`rival`], noted now or before.
pub(crate) async fn take_on_link(engine: &Arc<Engine>, envelope: Envelope) -> Option<Control> {
    let theirs = envelope.standing().ok()?;
    take(engine, envelope).await;
    to_rival(engine, &theirs)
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
    /// What this side does next about where theirs stands: ask for it, one
    /// ask at a time, or send ours when it is a [`rival`].
    fn next(&mut self, engine: &Engine) -> Option<Control> {
        if rival(engine, &self.theirs) {
            return self.send(engine);
        }
        if self.waiting
            || self.asked.as_ref() == Some(&self.theirs)
            || !wanted(engine, &self.theirs)
        {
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
                engine.mesh_spread().note(&self.member, &policy);
                self.theirs = policy;
                self.next(engine)
            }
            Control::PolicyGet => self.send(engine),
            Control::Policy { envelope } => {
                // What we asked for, but another machine was faster: no
                // strike. Judged by what we asked for, never by what the
                // other side says now, or it could always claim this.
                let late = self.waiting
                    && self
                        .asked
                        .as_ref()
                        .is_some_and(|asked| !wanted(engine, asked));
                self.waiting = false;
                match take(engine, envelope).await {
                    // Only an admin can make one, so this can't be used to
                    // buy more refused ones.
                    Learned::Applied => self.strikes = 0,
                    Learned::Conflict => {}
                    Learned::Nothing => self.strikes += u32::from(!late),
                }
                self.next(engine)
            }
            _ => None,
        }
    }

    /// Our policy may have changed, or a conflict was noted: say what we
    /// hold now, and what follows from it.
    fn changed(&mut self, engine: &Engine) -> Vec<Control> {
        let ours = engine.mesh_standing();
        let mut say = Vec::new();
        if ours != self.said {
            self.said = ours.clone();
            say.push(Control::PolicyAvailable { policy: ours });
        }
        say.extend(self.next(engine));
        say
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
    lines: &mut mpsc::Receiver<Line>,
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
        engine.mesh_spread().note(member, &talk.theirs);
        let mut changes = engine.mesh_changes();
        // A change between our hello and now is still to be said.
        changes.mark_changed();
        (changes, Vec::from_iter(talk.next(&engine)))
    };
    let mut listening = true;
    loop {
        for control in &say {
            if write_json(write, control).await.is_err() {
                return End::Closed;
            }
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
                        Vec::from_iter(say)
                    }
                    Err(_) => match Closing::parse(&line) {
                        Some(notice) => return End::Notice(notice.code),
                        None => Vec::new(),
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
pub(crate) fn backoff(attempt: u32) -> Duration {
    let half = (1u64 << attempt.min(10)).min(LONGEST_WAIT) * 500;
    Duration::from_millis(half + rand::random_range(0..=half))
}

/// Bring every machine to this one's policy while the engine lives.
pub(crate) async fn run(engine: Weak<Engine>) {
    run_with(engine, CATCH_UP_LIMIT).await;
}

async fn run_with(engine: Weak<Engine>, catch_up_limit: Duration) {
    // Since when this machine may stop waiting. With another admin that is
    // the first answer: after a long time offline, there must be time to
    // pull what it names.
    let mut waiting: Option<tokio::time::Instant> = None;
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
        // Not caught up: a newer policy ends the wait below as it applies,
        // a round nobody answered is tried again, and the limit ends it too.
        // Until then the next policy signed here carries the grants.
        waiting = strong
            .mesh_spread()
            .may_stop_waiting(&strong)
            .then(|| waiting.unwrap_or_else(tokio::time::Instant::now));
        let left = waiting.map(|since| catch_up_limit.saturating_sub(since.elapsed()));
        let due = left == Some(Duration::ZERO) || strong.mesh_spread().caught_up(&strong);
        // A failure (a full disk) is tried again: with every machine
        // current, nothing else might end the wait below.
        let again = if due && !strong.upgrade_preset_grants().await {
            Some(catch_up_limit)
        } else {
            left.filter(|left| !left.is_zero())
        };
        let wait = match again {
            Some(again) => Some(wait.map_or(again, |wait| wait.min(again))),
            None => wait,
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
