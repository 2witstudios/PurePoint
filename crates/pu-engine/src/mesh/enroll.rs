//! Device sign-in on an admin's approval (C46, MESH-PHONE; Rev 2.8 ruling
//! 4, Rev 2.8.5 rulings 20–23).
//!
//! - **Invite.** `MeshDeviceInvite` makes one live token for 5 minutes; a
//!   new one replaces it. Only its SHA-256 is kept. While it lives the edge
//!   offers `pu-enroll/1`; otherwise that ALPN meets
//!   `no_application_protocol`.
//! - **Session** (`pu-enroll/1`, TLS 1.3 server-authenticated only). The
//!   server presents its member certificate *and the root*, so the device
//!   can check the root against the invite's `root_sha256` and the member
//!   against the invite's `computer`. The device sends one line,
//!   `{"type":"enroll","token":"…","request":SignedJoinRequest}`; the
//!   computer answers `join_pending` (again every 30 s) and then one of
//!   `join_approved`, `join_refused {reason}` or `join_expired`, and closes.
//!   After 10 minutes it closes on `join_pending`; the device redials with
//!   the same request and no token (ruling 22), matched to its pending
//!   entry in canonical form (RFC 8785).
//! - **Checks**, in order, each audited: C48's caps (before TLS), the token
//!   (constant time, spent on its first use even if a later check fails),
//!   the proof of possession, the time, the name, a device, not revoked,
//!   not in the roster, and a free pending slot.
//! - **Approval** (ruling 23). A computer that isn't an admin announces the
//!   join to every admin (`MeshJoinAnnounce`, and `join_pending` over the
//!   hub link). An admin claims it from the holder (`MeshJoinClaim`, a 60 s
//!   lease, so the first approval wins), checks the proof itself, signs,
//!   and delivers the bundle (`MeshJoinDeliver`), which the holder checks
//!   against its pin and the request it holds before answering the device.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pu_core::mesh::join::{JoinBundle, SignedJoinRequest};
use pu_core::mesh::root::MemberKind;
use pu_core::mesh::store::{PendingJoin, PendingOutcome, PendingRefusal};
use pu_core::protocol::{PendingDevice, Request, Response};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::engine::Engine;

/// The ALPN value of device enrolment (C46).
pub const ALPN_ENROL: &[u8] = b"pu-enroll/1";
/// The long poll: a session closes after this, and the device redials.
pub const LONG_POLL: Duration = Duration::from_secs(10 * 60);
/// `join_pending` is sent again this often, so no hop idles the session out.
pub const KEEPALIVE: Duration = Duration::from_secs(30);
/// How long the device has to send its request after TLS.
pub const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
/// An admin's lease on approving a join it claimed (ruling 23).
pub const CLAIM_LEASE: Duration = Duration::from_secs(60);
/// `pu-enroll/1` sessions in flight per computer (C48).
pub const MAX_IN_FLIGHT: usize = 4;
/// New `pu-enroll/1` sessions per source per minute (C48).
pub const PER_SOURCE_PER_MINUTE: usize = 5;
/// Joins an admin keeps per announcing computer (ruling 23).
pub const ANNOUNCED_PER_HOLDER: usize = 16;
/// The longest line a device may send.
const MAX_LINE: u64 = 64 * 1024;
/// How long a call to another computer may take.
const CALL_DEADLINE: Duration = Duration::from_secs(10);

/// Why an enrolment is refused: `join_refused`'s `reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Not one `enroll` line.
    Malformed,
    /// No live invite, a wrong or spent token, or a redial with no pending
    /// entry for exactly this request.
    Token,
    /// The proof of possession failed (a signature or the ID).
    Proof,
    /// Issued more than 10 minutes from this computer's clock.
    Time,
    /// Not a roster name (C28 rulings 10 and 12).
    Name,
    /// Not a device.
    Kind,
    /// The member is revoked.
    Revoked,
    /// The member is in the roster already.
    Member,
    /// [`pu_core::mesh::store::PENDING_MAX`] joins are pending.
    Full,
    /// An admin refused it.
    Refused,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::Token => "token",
            Self::Proof => "proof",
            Self::Time => "time",
            Self::Name => "name",
            Self::Kind => "kind",
            Self::Revoked => "revoked",
            Self::Member => "member",
            Self::Full => "full",
            Self::Refused => "refused",
        }
    }
}

/// What the device sends.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum FromDevice {
    Enroll {
        /// A redial has no `token` key at all; `"token": null` is
        /// malformed (ruling 27).
        #[serde(default, deserialize_with = "present")]
        token: Option<String>,
        request: serde_json::Value,
    },
}

/// A key that is there holds a string: only its absence means `None`.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

/// What the computer answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToDevice {
    JoinPending {
        member_id: String,
        expires_at: i64,
    },
    JoinApproved {
        member_cert_pem: String,
        root_cert_pem: String,
        policy_envelope: pu_core::mesh::policy::Envelope,
    },
    JoinRefused {
        reason: String,
    },
    JoinExpired,
}

/// The live invite: the token's hash and when it ends.
struct LiveInvite {
    token_sha256: [u8; 32],
    expires_at: i64,
}

/// A join another computer announced to this admin.
#[derive(Debug, Clone)]
struct Announced {
    name: String,
    at: i64,
    expires_at: i64,
    via: String,
}

/// The engine's enrolment state.
pub struct Enrolment {
    invite: Mutex<Option<LiveInvite>>,
    in_flight: Arc<tokio::sync::Semaphore>,
    per_source: super::edge::RateLimit,
    /// Bumped whenever a held join is decided, so its long poll answers.
    decided: tokio::sync::watch::Sender<u64>,
    announced: Mutex<HashMap<String, Announced>>,
    claims: Mutex<HashMap<String, (String, Instant)>>,
}

impl Default for Enrolment {
    fn default() -> Self {
        Self {
            invite: Mutex::new(None),
            in_flight: Arc::new(tokio::sync::Semaphore::new(MAX_IN_FLIGHT)),
            per_source: super::edge::RateLimit::new(PER_SOURCE_PER_MINUTE),
            decided: tokio::sync::watch::channel(0).0,
            announced: Mutex::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
        }
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

/// Equal in constant time (both are fixed-length hashes).
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Enrolment {
    /// Keep `token` as the one live invite until `expires_at`.
    pub fn set_invite(&self, token: &str, expires_at: i64) {
        *lock(&self.invite) = Some(LiveInvite {
            token_sha256: sha256(token.as_bytes()),
            expires_at,
        });
    }

    /// Whether an invite is live at `now`: only then is `pu-enroll/1` offered.
    pub fn invite_live(&self, now: i64) -> bool {
        lock(&self.invite)
            .as_ref()
            .is_some_and(|invite| now < invite.expires_at)
    }

    /// Spend `token`: `true` once, for the live invite's own token, which
    /// is then gone whatever the request's later checks say (ruling 4).
    pub fn spend(&self, token: &str, now: i64) -> bool {
        let mut invite = lock(&self.invite);
        let matches = invite.as_ref().is_some_and(|live| {
            now < live.expires_at && same(&live.token_sha256, &sha256(token.as_bytes()))
        });
        if matches {
            *invite = None;
        }
        matches
    }

    /// C48 before TLS: a slot among the sessions in flight, and the
    /// source's rate (`key` is `edge::rate_key`).
    pub(crate) fn admit(&self, key: &str) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let permit = self.in_flight.clone().try_acquire_owned().ok()?;
        self.per_source.allow(key).then_some(permit)
    }

    /// C48's per-source rate alone (the hub's public face, before a splice).
    pub(crate) fn allow_source(&self, key: &str) -> bool {
        self.per_source.allow(key)
    }

    /// Wake every long poll: a held join was decided.
    pub fn decided(&self) {
        self.decided.send_modify(|n| *n += 1);
    }

    /// Record a join `via` holds. `false` past [`ANNOUNCED_PER_HOLDER`].
    pub fn announce(
        &self,
        member_id: &str,
        name: &str,
        at: i64,
        expires_at: i64,
        via: &str,
    ) -> bool {
        let mut announced = lock(&self.announced);
        let now = super::unix_now();
        announced.retain(|_, entry| entry.expires_at > now);
        let held = announced
            .iter()
            .filter(|(id, entry)| entry.via == via && id.as_str() != member_id)
            .count();
        if held >= ANNOUNCED_PER_HOLDER {
            return false;
        }
        announced.insert(
            member_id.to_string(),
            Announced {
                name: name.to_string(),
                at,
                expires_at,
                via: via.to_string(),
            },
        );
        true
    }

    /// The computer holding `member_id`'s announced join.
    pub fn holder(&self, member_id: &str, now: i64) -> Option<String> {
        lock(&self.announced)
            .get(member_id)
            .filter(|entry| entry.expires_at > now)
            .map(|entry| entry.via.clone())
    }

    /// Forget an announced join (decided).
    pub fn forget(&self, member_id: &str) {
        lock(&self.announced).remove(member_id);
    }

    /// The announced joins, as listed.
    pub fn announced(&self, now: i64) -> Vec<PendingDevice> {
        lock(&self.announced)
            .iter()
            .filter(|(_, entry)| entry.expires_at > now)
            .map(|(member_id, entry)| PendingDevice {
                member_id: member_id.clone(),
                name: entry.name.clone(),
                at: entry.at,
                expires_at: entry.expires_at,
                via: entry.via.clone(),
            })
            .collect()
    }

    /// Take or renew `admin`'s lease on `member_id`; `false` while another
    /// admin holds a live one.
    pub fn claim(&self, member_id: &str, admin: &str) -> bool {
        let mut claims = lock(&self.claims);
        let now = Instant::now();
        claims.retain(|_, (_, until)| *until > now);
        match claims.get(member_id) {
            Some((holder, _)) if holder != admin => false,
            _ => {
                claims.insert(
                    member_id.to_string(),
                    (admin.to_string(), now + CLAIM_LEASE),
                );
                true
            }
        }
    }

    /// Whether `admin` may decide `member_id`: no other admin holds a live
    /// lease on it.
    pub fn may_decide(&self, member_id: &str, admin: &str) -> bool {
        let now = Instant::now();
        lock(&self.claims)
            .get(member_id)
            .is_none_or(|(holder, until)| holder == admin || *until <= now)
    }

    /// The lease on `member_id` ends (it was decided).
    pub fn release(&self, member_id: &str) {
        lock(&self.claims).remove(member_id);
    }
}

/// The open joins held here, as listed.
pub fn listed(entry: &PendingJoin) -> PendingDevice {
    PendingDevice {
        member_id: entry.member_id.clone(),
        name: entry.name.clone(),
        at: entry.at,
        expires_at: entry.expires_at,
        via: entry.via.clone(),
    }
}

/// A request's canonical bytes (RFC 8785), what a redial is matched by.
fn canonical(request: &serde_json::Value) -> Option<String> {
    pu_core::mesh::jcs::canonicalize(request)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

async fn send<W: AsyncWrite + Unpin>(write: &mut W, message: &ToDevice) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    line.push(b'\n');
    write.write_all(&line).await?;
    write.flush().await
}

/// Serve one `pu-enroll/1` session (after TLS).
pub(crate) async fn serve<S>(
    engine: Arc<Engine>,
    tls: S,
    address: SocketAddr,
    via_hub: Option<String>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (read, mut write) = tokio::io::split(tls);
    let mut read = BufReader::new(read);
    let audit = |member: &str, outcome: &str| {
        let via = via_hub
            .as_deref()
            .map(|hub| format!(" via_hub={}", super::ingress::field(hub)))
            .unwrap_or_default();
        engine.mesh_audit(format!(
            "session=- event=enrol peer={} address={} alpn=pu-enroll/1 outcome={}{via}",
            super::ingress::field(member),
            super::ingress::field(&address.to_string()),
            super::ingress::field(outcome)
        ));
    };
    let mut line = Vec::new();
    let mut limited = (&mut read).take(MAX_LINE + 1);
    let read_line = limited.read_until(b'\n', &mut line);
    let refuse = |reason: Reason| ToDevice::JoinRefused {
        reason: reason.as_str().into(),
    };
    let parsed = match tokio::time::timeout(REQUEST_DEADLINE, read_line).await {
        Ok(Ok(n)) if n > 0 && (n as u64) <= MAX_LINE => {
            serde_json::from_slice::<FromDevice>(&line).ok()
        }
        _ => None,
    };
    let Some(FromDevice::Enroll { token, request }) = parsed else {
        audit("-", "error:malformed");
        let _ = send(&mut write, &refuse(Reason::Malformed)).await;
        return;
    };
    let entry = match admit(&engine, token.as_deref(), &request) {
        Ok(entry) => entry,
        Err((member, reason)) => {
            audit(&member, &format!("error:{}", reason.as_str()));
            let _ = send(&mut write, &refuse(reason)).await;
            return;
        }
    };
    audit(
        &entry.member_id,
        if token.is_some() { "pending" } else { "redial" },
    );
    if !engine.mesh_is_admin() {
        announce(&engine, &entry);
    }
    let answer = long_poll(&engine, &entry, &mut read, &mut write).await;
    if let Some(answer) = answer {
        let outcome = match &answer {
            ToDevice::JoinApproved { .. } => "approved",
            ToDevice::JoinRefused { .. } => "refused",
            ToDevice::JoinExpired => "expired",
            ToDevice::JoinPending { .. } => "pending",
        };
        if send(&mut write, &answer).await.is_ok() && outcome != "pending" {
            // Delivered: the entry has done its work.
            if let Some(store) = engine.mesh_store_if_any() {
                let _ = store.pending_remove(&entry.member_id);
            }
        }
        audit(&entry.member_id, outcome);
    }
    let _ = write.shutdown().await;
}

/// The checks before a join is held (C46, rulings 4 and 22): the entry, or
/// the member (when known) and why not.
fn admit(
    engine: &Engine,
    token: Option<&str>,
    request: &serde_json::Value,
) -> Result<PendingJoin, (String, Reason)> {
    let now = super::unix_now();
    let refused = |member: &str, reason| Err((member.to_string(), reason));
    let Some(canonical) = canonical(request) else {
        return refused("-", Reason::Malformed);
    };
    let Ok(signed) = serde_json::from_value::<SignedJoinRequest>(request.clone()) else {
        return refused("-", Reason::Malformed);
    };
    let member = signed.request.member_id.clone();
    let Some(store) = engine.mesh_store_if_any() else {
        return refused(&member, Reason::Token);
    };
    match token {
        // The token is spent before anything else is checked (ruling 4).
        Some(token) => {
            if !engine.mesh_enrolment().spend(token, now) {
                return refused(&member, Reason::Token);
            }
        }
        // A redial: only to the entry holding exactly this request.
        None => {
            return match store.pending_get(&member, now) {
                Ok(Some(entry)) if entry.request_json == canonical => Ok(entry),
                _ => refused(&member, Reason::Token),
            };
        }
    }
    if let Err(error) = signed.verify(now) {
        let reason = if pu_core::mesh::join::check_member_name(&signed.request.name).is_err() {
            Reason::Name
        } else if (signed.request.issued_at - now).abs() > pu_core::mesh::join::SKEW_SECONDS {
            Reason::Time
        } else {
            Reason::Proof
        };
        tracing::debug!(%error, member, "an enrolment request was refused");
        return refused(&member, reason);
    }
    if signed.request.kind != MemberKind::Device {
        return refused(&member, Reason::Kind);
    }
    if let Some(policy) = engine.mesh_policy() {
        if policy
            .revoked
            .iter()
            .any(|r| r.id.as_deref() == Some(member.as_str()))
        {
            return refused(&member, Reason::Revoked);
        }
        if policy.member(&member).is_some() {
            return refused(&member, Reason::Member);
        }
    }
    let Ok(identity) = engine.mesh_identity() else {
        return refused(&member, Reason::Token);
    };
    let entry = PendingJoin::new(canonical, &signed, &identity.me.member_id, now);
    match store.pending_add(&entry, now) {
        Ok(Ok(())) => Ok(entry),
        Ok(Err(PendingRefusal::Full)) => refused(&member, Reason::Full),
        Ok(Err(PendingRefusal::Different)) => refused(&member, Reason::Member),
        Err(_) => refused(&member, Reason::Full),
    }
}

/// Wait for the entry's outcome: the answer to send, or `None` when the
/// device went away.
async fn long_poll<R, W>(
    engine: &Engine,
    entry: &PendingJoin,
    read: &mut R,
    write: &mut W,
) -> Option<ToDevice>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let pending = ToDevice::JoinPending {
        member_id: entry.member_id.clone(),
        expires_at: entry.expires_at,
    };
    let mut decided = engine.mesh_enrolment().decided.subscribe();
    let end = tokio::time::sleep(LONG_POLL);
    tokio::pin!(end);
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    let mut sink = [0u8; 256];
    loop {
        let now = super::unix_now();
        let held = engine
            .mesh_store_if_any()
            .and_then(|store| store.pending_get(&entry.member_id, now).ok().flatten());
        match held.and_then(|held| held.outcome) {
            Some(PendingOutcome::Approved { bundle }) => return Some(approved(bundle)),
            Some(PendingOutcome::Refused) => {
                return Some(ToDevice::JoinRefused {
                    reason: Reason::Refused.as_str().into(),
                });
            }
            None if now >= entry.expires_at => return Some(ToDevice::JoinExpired),
            None => {}
        }
        tokio::select! {
            _ = keepalive.tick() => {
                if send(write, &pending).await.is_err() {
                    return None;
                }
            }
            changed = decided.changed() => {
                if changed.is_err() {
                    return None;
                }
            }
            // The device sends nothing more: anything, or its close, ends it.
            _ = read.read(&mut sink) => return None,
            () = &mut end => return Some(pending),
        }
    }
}

fn approved(bundle: JoinBundle) -> ToDevice {
    ToDevice::JoinApproved {
        member_cert_pem: bundle.member_cert_pem,
        root_cert_pem: bundle.root_cert_pem,
        policy_envelope: bundle.policy_envelope,
    }
}

/// Tell every admin of a join held here (ruling 23): over the hub link,
/// and to each admin computer directly, off the session's path.
pub(crate) fn announce(engine: &Arc<Engine>, entry: &PendingJoin) {
    let _ = engine.mesh_link().send(super::link::Control::JoinPending {
        member_id: entry.member_id.clone(),
        name: entry.name.clone(),
        at: entry.at,
        expires_at: entry.expires_at,
        via: None,
    });
    let Some(policy) = engine.mesh_policy() else {
        return;
    };
    let me = entry.via.clone();
    let admins: Vec<String> = policy
        .members
        .iter()
        .filter(|m| m.admin && m.kind == MemberKind::Computer && m.id != me)
        .map(|m| m.id.clone())
        .collect();
    for admin in admins {
        let engine = engine.clone();
        let request = Request::MeshJoinAnnounce {
            member_id: entry.member_id.clone(),
            name: entry.name.clone(),
            at: entry.at,
            expires_at: entry.expires_at,
        };
        tokio::spawn(async move {
            if let Err(error) = call(&engine, &admin, &request).await {
                tracing::debug!(%admin, code = %error.code, "could not announce a device join");
            }
        });
    }
}

/// How often held joins are told to admins again, and expired ones swept:
/// an admin that was away when a join arrived still hears of it.
pub const UPKEEP: Duration = Duration::from_secs(5 * 60);

/// Sweep expired joins and announce the open ones again, every
/// [`UPKEEP`], for the engine's life.
pub(crate) async fn upkeep(engine: std::sync::Weak<Engine>) {
    let mut tick = tokio::time::interval(UPKEEP);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(engine) = engine.upgrade() else {
            return;
        };
        if let Some(store) = engine.mesh_store_if_any() {
            let _ = store.pending_sweep(super::unix_now());
        }
        engine.announce_held_joins();
    }
}

/// One request to `member` over the router, and its answer line.
pub(crate) async fn call(
    engine: &Arc<Engine>,
    member: &str,
    request: &Request,
) -> Result<Response, super::peer::PeerError> {
    let unreachable = |message: String| {
        super::peer::PeerError::new(crate::engine_state::codes::PEER_UNREACHABLE, message)
    };
    let asked = tokio::time::timeout(CALL_DEADLINE, async {
        let route = engine.mesh_route(member).await?;
        let (read, mut write, _in_use) = route.open().await?;
        let mut line = serde_json::to_vec(request).map_err(|e| unreachable(e.to_string()))?;
        line.push(b'\n');
        write
            .write_all(&line)
            .await
            .map_err(|e| unreachable(e.to_string()))?;
        let mut answer = String::new();
        BufReader::new(read)
            .take(4 * 1024 * 1024)
            .read_line(&mut answer)
            .await
            .map_err(|e| unreachable(e.to_string()))?;
        serde_json::from_str::<Response>(answer.trim())
            .map_err(|_| unreachable(format!("no answer from {member}")))
    })
    .await;
    asked.unwrap_or_else(|_| Err(unreachable(format!("{member} did not answer in time"))))
}

#[cfg(test)]
#[path = "enroll_tests.rs"]
mod tests;
