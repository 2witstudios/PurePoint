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
use tokio::time::Instant;

use crate::audit::Entry;

#[cfg(target_os = "macos")]
mod mach;
#[cfg(target_os = "macos")]
mod signature;

/// The error code of a request that needs the app's proof.
pub const APP_ONLY: &str = "APP_ONLY";

/// How long a value that is good once is good.
const GOOD_FOR: Duration = Duration::from_secs(10);

/// How long a request that comes again waits for its proof, which takes
/// another way than the request.
const PROOF_WITHIN: Duration = Duration::from_secs(5);

/// The most requests that wait for a proof at once.
const MOST: usize = 64;

type Hash = [u8; 32];

/// The requests of this daemon that wait for the app's proof.
#[derive(Debug)]
pub(crate) struct AppProofs {
    /// The Mach service that takes the proofs. No other daemon has this name.
    service: String,
    wanted: Mutex<Vec<Wanted>>,
    proven: Notify,
}

#[derive(Debug)]
struct Wanted {
    request: Hash,
    /// What the app has to send for it.
    proof: Hash,
    until: Instant,
    proven: bool,
    /// Its line in the audit, written if nobody proves it.
    _refused: Refused,
}

/// Written to the audit when dropped before the request was proven.
#[derive(Debug, Default)]
struct Refused(Option<(Entry, Response)>);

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
            proven: Notify::new(),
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
        self.prove(&proof_of(prove, line));
    }

    fn wanted(&self) -> MutexGuard<'_, Vec<Wanted>> {
        let mut wanted = self.wanted.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        wanted.retain(|one| one.until > now);
        wanted
    }

    /// Whether `proof` is one that is waited for.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn waits_for(&self, proof: &Hash) -> bool {
        self.wanted().iter().any(|one| one.proof == *proof)
    }

    /// The app has sent `proof`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn prove(&self, proof: &Hash) {
        if let Some(one) = self.wanted().iter_mut().find(|one| one.proof == *proof) {
            one.proven = true;
        }
        self.proven.notify_waiters();
    }

    /// Take the proof for `line`, which says `request`. Without one, the
    /// refusal says how to give it. `refused` is the line of the audit.
    pub(crate) async fn take(
        self: &Arc<Self>,
        line: &str,
        request: &Request,
        refused: Entry,
    ) -> Result<(), Box<Response>> {
        let line = line.trim();
        let hash: Hash = Sha256::digest(line).into();
        let deadline = Instant::now() + PROOF_WITHIN;
        let mut asked_before = false;
        loop {
            let proven = self.proven.notified();
            tokio::pin!(proven);
            proven.as_mut().enable();
            {
                let mut wanted = self.wanted();
                let same = |one: &Wanted| one.request == hash;
                if let Some(at) = wanted.iter().position(|one| same(one) && one.proven) {
                    let mut one = wanted.swap_remove(at);
                    one._refused.0 = None;
                    drop(wanted);
                    refused.not_written();
                    return Ok(());
                }
                if !wanted.iter().any(same) {
                    break;
                }
            }
            asked_before = true;
            if tokio::time::timeout_at(deadline, proven).await.is_err() {
                break;
            }
        }
        let refusal = refusal(request);
        // It had its chance, or too many wait.
        if asked_before || self.wanted().len() >= MOST {
            refused.answered_with(&refusal);
            return Err(Box::new(refusal));
        }
        let once: Hash = rand::rng().random();
        let prove = ProveApp {
            service: self.service.clone(),
            once: once.iter().map(|b| format!("{b:02x}")).collect(),
        };
        self.wanted().push(Wanted {
            request: hash,
            proof: proof_of(&prove, line),
            until: Instant::now() + GOOD_FOR,
            proven: false,
            _refused: Refused(Some((refused, refusal.clone()))),
        });
        // The audit has a refusal that nobody came back for.
        let proofs = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(GOOD_FOR).await;
            drop(proofs.wanted());
        });
        Err(Box::new(refusal.with_detail(ErrorDetail {
            prove: Some(prove),
            ..ErrorDetail::default()
        })))
    }
}

/// Says where the person does it instead.
fn refusal(request: &Request) -> Response {
    let place = match crate::roles::carried(request) {
        Request::ConversationRespond { .. } => {
            "answer it in the PurePoint app, or on a paired phone"
        }
        Request::ComputerRuleAdd { .. } => {
            "answer “Always” in the PurePoint app when an agent asks. Only a rule that says never can be made here"
        }
        Request::RoleApprove { .. } => "approve it in the PurePoint app",
        Request::MeshCreate { .. }
        | Request::MeshJoin { .. }
        | Request::MeshApprove { .. }
        | Request::MeshAddAdmin { .. }
        | Request::MeshRecover { .. } => {
            "do it in the PurePoint app on this Mac, under Settings › Machines & devices"
        }
        _ => "choose it in the PurePoint app, under Settings › Computer use",
    };
    Response::error(
        APP_ONLY,
        format!(
            "on a Mac, this can't be done in a terminal, because an agent could do it there too: {place}"
        ),
    )
}

#[cfg(test)]
mod tests;
