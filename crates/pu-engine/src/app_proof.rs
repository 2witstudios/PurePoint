//! Proof that PurePoint's own app asks for what only the person may do.
//!
//! On a Mac, a program that `launchd` or `sshd` started can't be traced to the
//! agent behind it, so by its process alone it would count as the person
//! ([`crate::callers`]). The daemon delivered with the app therefore wants
//! more for such a request:
//!
//! 1. It refuses the request, and names a Mach service of its own and a value
//!    that is good once.
//! 2. The app sends that service the hash of both and of the request, and
//!    asks again.
//! 3. The kernel puts the sender's audit token on the message. The daemon
//!    checks the code behind it against the app's signature.
//!
//! The socket can't say it: what `LOCAL_PEERTOKEN` names is whatever program
//! the process at the other end runs when it is asked. An agent's could
//! connect, leave the socket to a child, and turn into the real app. A
//! message's token is that of its sender as it sent it, and running another
//! program changes it (<https://developer.apple.com/forums/thread/853041>).

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pu_core::protocol::{ErrorDetail, ProveApp, Request, Response};
use rand::RngExt as _;
use sha2::{Digest as _, Sha256};
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::audit::Entry;
use crate::roles::IN_THE_APP_ON_A_MAC;

#[cfg(target_os = "macos")]
mod mach;
#[cfg(target_os = "macos")]
mod signature;
#[cfg(target_os = "macos")]
pub(crate) use mach::{Token, token_of};
#[cfg(target_os = "macos")]
pub(crate) use signature::{app_is_delivered_as, is_delivered_as};

/// The error code of a request that needs the app's proof.
pub const APP_ONLY: &str = "APP_ONLY";

/// How long a value that is good once is good.
const GOOD_FOR: Duration = Duration::from_secs(10);

/// How long a request that comes again waits for its proof, which takes
/// another way than the request.
const ARRIVES_WITHIN: Duration = Duration::from_secs(5);

/// How long it takes to look at the app behind a proof, at the most. The first
/// time, all of its files are read.
const CHECKED_WITHIN: Duration = Duration::from_secs(20);

/// Why a proof isn't taken, for the person: what the Mac itself says of it is
/// in the daemon's log. Each goes on after "this Mac can't tell that it is
/// PurePoint".
const NOTHING_CAME: &str = "it heard nothing from the app";
const TOO_SLOW: &str = "it took too long to look at the app";

type Hash = [u8; 32];

/// The requests of this daemon that wait for the app's proof.
#[derive(Debug)]
pub(crate) struct AppProofs {
    /// The Mach service that takes the proofs. No other daemon has this name.
    service: String,
    wanted: Mutex<Vec<Wanted>>,
    changed: Notify,
}

#[derive(Debug)]
struct Wanted {
    /// What the app has to send. Nobody else can know it.
    proof: Hash,
    until: Instant,
    state: State,
    /// Its line in the audit, written if nobody proves it.
    refused: Refused,
}

#[derive(Debug, PartialEq)]
enum State {
    Wanted,
    /// Whoever sent it is looked at.
    Arrived,
    Proven,
    /// It isn't the app's, and why.
    Unproven(String),
}

/// The request of one connection that has to be proven: it alone can come
/// back with the proof, so no other caller can use it or keep the app from
/// it. Once this is gone, so is the request.
#[derive(Debug)]
pub(crate) struct Proving {
    proofs: Arc<AppProofs>,
    request: Hash,
    proof: Hash,
    /// Ends it when its time is over.
    ends: AbortHandle,
}

impl Drop for Proving {
    fn drop(&mut self) {
        self.ends.abort();
        // Not while the lock is held: it may write to the audit.
        let gone = self.proofs.remove(&self.proof);
        drop(gone);
    }
}

/// Written to the audit when dropped before the request was proven.
#[derive(Debug, Default)]
struct Refused(Option<(Entry, Response)>);

impl Refused {
    fn not_written(mut self) {
        if let Some((entry, _)) = self.0.take() {
            entry.not_written();
        }
    }
}

impl Drop for Refused {
    fn drop(&mut self) {
        if let Some((entry, refusal)) = self.0.take() {
            entry.answered_with(&refusal);
        }
    }
}

/// What proves `line` to the daemon behind `prove`.
fn proof_of(prove: &ProveApp, line: &str) -> Hash {
    let mut hash = Sha256::new();
    for part in [&prove.service, &prove.once] {
        hash.update(part.as_bytes());
        hash.update(b"\n");
    }
    hash.update(line.as_bytes());
    hash.finalize().into()
}

impl AppProofs {
    fn named(service: String) -> Arc<Self> {
        Arc::new(Self {
            service,
            wanted: Mutex::default(),
            changed: Notify::new(),
        })
    }

    /// Takes proofs from now on, if this is a daemon that was delivered with
    /// the app. One that was built here has no signature to go by.
    #[cfg(target_os = "macos")]
    pub(crate) fn start() -> Option<Arc<Self>> {
        if !signature::is_delivered() {
            tracing::info!("not signed for delivery: the app isn't asked for proof");
            return None;
        }
        let proofs = Self::named(Self::new_name());
        // Without the service nothing can be proven, and it stays refused.
        if let Err(error) = mach::serve(&proofs, signature::TheApp::default()) {
            tracing::error!(%error, "the app can't prove itself to this daemon");
        }
        Some(proofs)
    }

    #[cfg(target_os = "macos")]
    fn new_name() -> String {
        let id: u64 = rand::rng().random();
        format!(
            "com.2witstudios.PurePoint.engine.{}.{id:016x}",
            std::process::id()
        )
    }

    #[cfg(test)]
    pub(crate) fn here() -> Arc<Self> {
        Self::named("here".into())
    }

    #[cfg(test)]
    pub(crate) fn proven_by_the_app(&self, prove: &ProveApp, line: &str) {
        self.looked_at(&proof_of(prove, line), Ok(()));
    }

    #[cfg(all(test, unix))]
    pub(crate) fn not_the_apps(&self, prove: &ProveApp, line: &str, why: &str) {
        self.looked_at(&proof_of(prove, line), Err(why.into()));
    }

    fn wanted(&self) -> MutexGuard<'_, Vec<Wanted>> {
        self.wanted.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn remove(&self, proof: &Hash) -> Option<Wanted> {
        let mut wanted = self.wanted();
        let at = wanted.iter().position(|one| one.proof == *proof)?;
        Some(wanted.swap_remove(at))
    }

    /// `proof` came. Whether it is one that is waited for: then
    /// [`Self::looked_at`] says whose it is.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn arrived(&self, proof: &Hash) -> bool {
        let now = Instant::now();
        let mut wanted = self.wanted();
        let waits = |one: &&mut Wanted| {
            one.proof == *proof && one.state == State::Wanted && one.until > now
        };
        let Some(one) = wanted.iter_mut().find(waits) else {
            return false;
        };
        one.state = State::Arrived;
        one.until = now + CHECKED_WITHIN;
        drop(wanted);
        self.changed.notify_waiters();
        true
    }

    /// Whether whoever sent `proof` is the app, or why not.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn looked_at(&self, proof: &Hash, whose: Result<(), String>) {
        let now = Instant::now();
        let mut wanted = self.wanted();
        let theirs = |one: &&mut Wanted| one.proof == *proof && one.until > now;
        if let Some(one) = wanted.iter_mut().find(theirs) {
            one.state = whose.map_or_else(State::Unproven, |()| State::Proven);
        }
        drop(wanted);
        self.changed.notify_waiters();
    }

    /// Whether `proof` was the app's, once that is known, or why not.
    async fn outcome(&self, proof: &Hash) -> Result<(), String> {
        let arrives = Instant::now() + ARRIVES_WITHIN;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let (until, late) = {
                let now = Instant::now();
                let wanted = self.wanted();
                let one = wanted.iter().find(|one| one.proof == *proof);
                match one.filter(|one| one.until > now) {
                    None => return Err(TOO_SLOW.into()),
                    Some(one) => match &one.state {
                        State::Proven => return Ok(()),
                        State::Unproven(why) => return Err(why.clone()),
                        State::Wanted => (arrives.min(one.until), NOTHING_CAME),
                        State::Arrived => (one.until, TOO_SLOW),
                    },
                }
            };
            if tokio::time::timeout_at(until, changed).await.is_err() {
                return Err(late.into());
            }
        }
    }

    /// Take the proof for `line`, which says `request`. Without one, the
    /// refusal says how to give it, and `proving`, which is the connection's,
    /// keeps what it has to be. `refused` is the line of the audit.
    pub(crate) async fn take(
        self: &Arc<Self>,
        proving: &mut Option<Proving>,
        line: &str,
        request: &Request,
        refused: Entry,
    ) -> Result<(), Box<Response>> {
        let line = line.trim();
        let hash: Hash = Sha256::digest(line).into();
        if let Some(mine) = proving.take().filter(|mine| mine.request == hash) {
            let outcome = self.outcome(&mine.proof).await;
            // One line in the audit is enough, or none.
            if let Some(one) = self.remove(&mine.proof) {
                one.refused.not_written();
            }
            let Err(why) = outcome else {
                refused.not_written();
                return Ok(());
            };
            let refusal = refusal(request, Some(&why));
            refused.answered_with(&refusal);
            return Err(Box::new(refusal.with_detail(ErrorDetail {
                unproven: Some(why),
                ..ErrorDetail::default()
            })));
        }
        let refusal = refusal(request, None);
        let once: Hash = rand::rng().random();
        let prove = ProveApp {
            service: self.service.clone(),
            once: once.iter().map(|b| format!("{b:02x}")).collect(),
        };
        let proof = proof_of(&prove, line);
        self.wanted().push(Wanted {
            proof,
            until: Instant::now() + GOOD_FOR,
            state: State::Wanted,
            refused: Refused(Some((refused, refusal.clone()))),
        });
        // The audit has a refusal that nobody came back for, also when the
        // connection stays open.
        let proofs = Arc::clone(self);
        let ends = tokio::spawn(async move {
            tokio::time::sleep(GOOD_FOR + CHECKED_WITHIN).await;
            drop(proofs.remove(&proof));
        });
        *proving = Some(Proving {
            proofs: Arc::clone(self),
            request: hash,
            proof,
            ends: ends.abort_handle(),
        });
        Err(Box::new(refusal.with_detail(ErrorDetail {
            prove: Some(prove),
            ..ErrorDetail::default()
        })))
    }
}

/// Says where the person does it instead, and `why` the proof wasn't taken.
fn refusal(request: &Request, why: Option<&str>) -> Response {
    let place = match crate::roles::carried(request) {
        Request::ConversationRespond { .. } => {
            "answer it in the PurePoint app, or on a paired phone"
        }
        Request::ComputerRuleAdd { .. } => {
            "answer “Always” in the PurePoint app when an agent asks. Only a rule that says never, for good, can be made here"
        }
        Request::RoleApprove { .. } => &format!("approve it {IN_THE_APP_ON_A_MAC}"),
        Request::OwnToolFetch { .. } => {
            "choose it in the PurePoint app, under Agents & skills › Tools"
        }
        Request::OwnToolSave { .. } => {
            "a saved key or its command was given for what the tool runs now. Change it in the PurePoint app, under Agents & skills › Tools, or type every value again"
        }
        Request::AppProof => "it is how the PurePoint app finds out whether it can",
        _ => &format!("choose it under Settings › Computer use {IN_THE_APP_ON_A_MAC}"),
    };
    let told = match why {
        Some(why) => format!(
            "the daemon of this Mac couldn't tell that it is the PurePoint app that asks: {why}. Quit PurePoint and open it again. Until it works, agents' questions can be answered on a paired phone"
        ),
        None => format!(
            "on a Mac, this can't be done in a terminal, because an agent could do it there too: {place}"
        ),
    };
    Response::error(APP_ONLY, told)
}

#[cfg(test)]
mod tests;
