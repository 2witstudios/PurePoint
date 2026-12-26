//! Joining on an admin's approval (C46, MESH-PHONE; Rev 2.8 ruling 4, Rev
//! 2.8.5 rulings 20–23; V8): a phone or tablet that scanned an invite, or a
//! machine given a code ([`super::join`] is its side). "Device" below is
//! either, unless it says otherwise.
//!
//! - **Invite.** `MeshInvite` makes one live token of its kind, for 5
//!   minutes (a phone's QR) or 15 (a machine's code); a new one replaces it,
//!   and each admits only its own kind. Only its SHA-256 is kept. While a
//!   phone's lives the edge offers `pu-enroll/1`; a machine's is offered
//!   only to a ClientHello naming it by its hint (ruling 32). Otherwise
//!   that ALPN meets `no_application_protocol`. A machine's code is
//!   remembered for [`ENDED_KEPT`] after it ended, so whoever holds it hears
//!   whether it was used, replaced or expired.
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
//!   the proof of possession, the time, the name, the invite's kind, not
//!   revoked, not in the roster (a machine may be: one that left keeps its
//!   key and comes back), and a free pending slot. A machine refused as
//!   revoked may send one more request on the same session, with its new key.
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
use pu_core::mesh::store::{PENDING_TTL, PendingJoin, PendingOutcome, PendingRefusal};
use pu_core::protocol::{PendingMember, Request, Response};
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
/// Joins an admin keeps per announcing computer (ruling 23); in all, this
/// many per roster computer.
pub const ANNOUNCED_PER_HOLDER: usize = 16;
/// How long the device has to confirm an outcome (`join_received`) before
/// the session closes; unconfirmed, the outcome waits for a redial
/// (Rev 2.8.6 ruling 30).
pub const RECEIPT_DEADLINE: Duration = Duration::from_secs(10);
/// The longest line a device may send.
pub(super) const MAX_LINE: u64 = 64 * 1024;
/// How long an ended machine code is remembered, to say what became of it.
pub const ENDED_KEPT: i64 = 60 * 60;
/// How long a machine refused as revoked has to make its new key and ask
/// again (a hardware key can take a while).
pub const NEW_KEY_DEADLINE: Duration = Duration::from_secs(30);
/// How long a call to another computer may take.
pub(crate) const CALL_DEADLINE: Duration = Duration::from_secs(10);

/// Why an enrolment is refused: `join_refused`'s `reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Not one `enroll` line.
    Malformed,
    /// No live invite, a wrong or spent token, or a redial with no pending
    /// entry for exactly this request.
    Token,
    /// The code was used already (a machine's only, as the next two).
    Used,
    /// A newer code replaced it.
    Replaced,
    /// It ran out.
    Expired,
    /// The proof of possession failed (a signature or the ID).
    Proof,
    /// Issued more than 10 minutes from this computer's clock.
    Time,
    /// Not a roster name (C28 rulings 10 and 12).
    Name,
    /// Another member has the name (a machine's only: a device hears it
    /// from the admin).
    NameTaken,
    /// Not the kind the invite is for.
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
            Self::Used => "used",
            Self::Replaced => "replaced",
            Self::Expired => "expired",
            Self::Proof => "proof",
            Self::Time => "time",
            Self::Name => "name",
            Self::NameTaken => "name_taken",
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
    /// The device has its outcome: the entry can go (ruling 30).
    JoinReceived,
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
        policy_envelope: Box<pu_core::mesh::policy::Envelope>,
    },
    JoinRefused {
        reason: String,
    },
    JoinExpired,
}

/// A live invite: the token's hash and when it ends.
struct LiveInvite {
    token_sha256: [u8; 32],
    expires_at: i64,
    /// What a machine names its code by in the ClientHello (V8).
    hint: Option<String>,
}

/// The live invites, one of each kind, and the machine codes that ended.
#[derive(Default)]
struct Invites {
    device: Option<LiveInvite>,
    /// Kept past its expiry, until replaced: it then says `expired`.
    machine: Option<LiveInvite>,
    /// Hint, why it ended, and until when that is remembered.
    ended: Vec<(String, Reason, i64)>,
}

impl Invites {
    /// The machine code ended for `reason`: remember it by its hint.
    fn end_machine(&mut self, reason: Reason, now: i64) {
        self.ended.retain(|(_, _, until)| *until > now);
        if let Some(LiveInvite {
            hint: Some(hint),
            expires_at,
            ..
        }) = self.machine.take()
        {
            // One that had run out by itself stays expired.
            let reason = if now >= expires_at {
                Reason::Expired
            } else {
                reason
            };
            self.ended.push((hint, reason, now + ENDED_KEPT));
        }
    }

    /// Why the machine code `hint` names no longer admits anyone.
    fn ended(&self, hint: &str, now: i64) -> Option<Reason> {
        self.ended
            .iter()
            .find(|(ended, _, until)| *until > now && same_hint(ended, hint))
            .map(|(_, reason, _)| *reason)
    }
}

/// A join another computer announced to this admin.
#[derive(Debug, Clone)]
struct Announced {
    name: String,
    at: i64,
    expires_at: i64,
    via: String,
    /// The certificate the roster had for this member when the join was
    /// first announced (a machine coming back): another one means decided.
    serial: Option<String>,
    /// Its PurePoint can't read added admins (plan A25).
    needs_update: bool,
}

/// The engine's enrolment state.
pub struct Enrolment {
    invites: Mutex<Invites>,
    in_flight: Arc<tokio::sync::Semaphore>,
    per_source: super::edge::RateLimit,
    /// Bumped whenever a held join is decided, so its long poll answers.
    decided: tokio::sync::watch::Sender<u64>,
    announced: Mutex<HashMap<String, Announced>>,
    claims: Mutex<HashMap<String, (String, Instant)>>,
    /// Joins this admin is deciding now: one decision at a time per join
    /// (#578 code review 2).
    deciding: Arc<Mutex<std::collections::HashSet<String>>>,
    /// The joins held here (member → expiry and redial hint), open or
    /// decided: `pu-enroll/1` is offered to a redial naming one's hint
    /// (ruling 32). Kept in memory so the edge reads no disk.
    held: Mutex<HashMap<String, (i64, Option<String>)>>,
    /// The one live long poll per held join: a newer session for the same
    /// join ends the older (C48: long polls are bounded by held joins).
    polls: Mutex<HashMap<String, (u64, Arc<tokio::sync::Notify>)>>,
    next_poll: std::sync::atomic::AtomicU64,
}

impl Default for Enrolment {
    fn default() -> Self {
        Self {
            invites: Mutex::default(),
            in_flight: Arc::new(tokio::sync::Semaphore::new(MAX_IN_FLIGHT)),
            per_source: super::edge::RateLimit::new(PER_SOURCE_PER_MINUTE),
            decided: tokio::sync::watch::channel(0).0,
            announced: Mutex::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
            deciding: Arc::default(),
            held: Mutex::new(HashMap::new()),
            polls: Mutex::new(HashMap::new()),
            next_poll: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

/// Two redial hints equal, in constant time for equal lengths (ruling 32).
fn same_hint(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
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
    /// Keep `token` as the one live invite for a `kind` until `expires_at`.
    pub fn set_invite(&self, kind: MemberKind, token: &str, expires_at: i64) {
        let live = LiveInvite {
            token_sha256: sha256(token.as_bytes()),
            expires_at,
            hint: pu_core::mesh::invite::redial_hint(token),
        };
        let mut invites = lock(&self.invites);
        match kind {
            MemberKind::Device => invites.device = Some(live),
            MemberKind::Computer => {
                invites.end_machine(Reason::Replaced, super::unix_now());
                invites.machine = Some(live);
            }
        }
    }

    /// Whether a phone's or tablet's invite is live at `now`.
    pub fn invite_live(&self, now: i64) -> bool {
        lock(&self.invites)
            .device
            .as_ref()
            .is_some_and(|invite| now < invite.expires_at)
    }

    /// Whether `hint` names a machine code of this computer's, live or
    /// ended less than [`ENDED_KEPT`] ago (V8).
    fn code_known(&self, hint: &str, now: i64) -> bool {
        let invites = lock(&self.invites);
        invites.ended(hint, now).is_some()
            || invites.machine.as_ref().is_some_and(|live| {
                now < live.expires_at + ENDED_KEPT
                    && live
                        .hint
                        .as_deref()
                        .is_some_and(|live| same_hint(live, hint))
            })
    }

    /// Whether `pu-enroll/1` is offered at `now` to a ClientHello naming
    /// `hint` (ruling 32): while a device's invite lives, to a token-less
    /// redial whose hint is a join's held here (ruling 22), or to a machine
    /// naming a code made here (V8). Nobody else learns the computer's
    /// certificates or that a join is waiting.
    pub fn offered(&self, now: i64, hint: Option<&str>) -> bool {
        self.invite_live(now)
            || hint.is_some_and(|hint| {
                self.code_known(hint, now)
                    || lock(&self.held).values().any(|(until, held)| {
                        *until > now && held.as_deref().is_some_and(|held| same_hint(held, hint))
                    })
            })
    }

    /// Whether any join is held here at `now`.
    #[cfg(test)]
    pub fn holding(&self, now: i64) -> bool {
        lock(&self.held).values().any(|(until, _)| *until > now)
    }

    /// A join held here until `expires_at`, redialled by `hint`.
    pub fn hold(&self, member_id: &str, expires_at: i64, hint: Option<&str>) {
        lock(&self.held).insert(
            member_id.to_string(),
            (expires_at, hint.map(str::to_string)),
        );
    }

    /// A held join is gone (confirmed, or swept).
    pub fn unhold(&self, member_id: &str) {
        lock(&self.held).remove(member_id);
    }

    /// The joins held, as the store has them (daemon start, the sweep):
    /// member, expiry and redial hint.
    pub fn set_held(&self, held: impl IntoIterator<Item = (String, i64, Option<String>)>) {
        *lock(&self.held) = held
            .into_iter()
            .map(|(member, until, hint)| (member, (until, hint)))
            .collect();
    }

    /// Start the one long poll for `member_id`, ending any older one.
    fn poll_start(&self, member_id: &str) -> (u64, Arc<tokio::sync::Notify>) {
        let id = self
            .next_poll
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let notify = Arc::new(tokio::sync::Notify::new());
        if let Some((_, older)) =
            lock(&self.polls).insert(member_id.to_string(), (id, notify.clone()))
        {
            older.notify_one();
        }
        (id, notify)
    }

    /// The long poll `id` for `member_id` ended.
    fn poll_end(&self, member_id: &str, id: u64) {
        let mut polls = lock(&self.polls);
        if polls.get(member_id).is_some_and(|(live, _)| *live == id) {
            polls.remove(member_id);
        }
    }

    /// Spend `token`: the kind its invite is for, once, for a live invite's
    /// own token, which is then gone whatever the request's later checks say
    /// (ruling 4). Otherwise why not: for a machine's code, what became of
    /// it.
    pub fn spend(&self, token: &str, now: i64) -> Result<MemberKind, Reason> {
        let mut invites = lock(&self.invites);
        let hash = sha256(token.as_bytes());
        let ours = |live: &Option<LiveInvite>| {
            live.as_ref()
                .filter(|live| same(&live.token_sha256, &hash))
                .map(|live| now < live.expires_at)
        };
        if ours(&invites.device) == Some(true) {
            invites.device = None;
            return Ok(MemberKind::Device);
        }
        match ours(&invites.machine) {
            Some(true) => {
                invites.end_machine(Reason::Used, now);
                Ok(MemberKind::Computer)
            }
            Some(false) => Err(Reason::Expired),
            None => Err(pu_core::mesh::invite::redial_hint(token)
                .and_then(|hint| invites.ended(&hint, now))
                .unwrap_or(Reason::Token)),
        }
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

    /// Record a join `via` holds (checked by the caller), kept at most
    /// [`PENDING_TTL`]. `false` past [`ANNOUNCED_PER_HOLDER`] for `via` or
    /// `total` in all, or when another computer's live announcement of the
    /// same join is kept: a holder is never replaced (#578 review 2).
    #[allow(clippy::too_many_arguments)]
    pub fn announce(
        &self,
        member_id: &str,
        name: &str,
        at: i64,
        expires_at: i64,
        via: &str,
        serial: Option<&str>,
        needs_update: bool,
        total: usize,
    ) -> bool {
        let mut announced = lock(&self.announced);
        let now = super::unix_now();
        let expires_at = expires_at
            .min(at.saturating_add(PENDING_TTL))
            .min(now + PENDING_TTL);
        if expires_at <= now {
            return false;
        }
        announced.retain(|_, entry| entry.expires_at > now);
        let mut serial = serial.map(str::to_string);
        if let Some(kept) = announced.get(member_id) {
            if kept.via != via {
                return false;
            }
            serial = kept.serial.clone();
        } else {
            let held = announced.values().filter(|entry| entry.via == via).count();
            if held >= ANNOUNCED_PER_HOLDER || announced.len() >= total {
                return false;
            }
        }
        announced.insert(
            member_id.to_string(),
            Announced {
                name: name.to_string(),
                at,
                expires_at,
                via: via.to_string(),
                serial,
                needs_update,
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

    /// The roster certificate `member_id` had when its join was announced.
    pub fn announced_serial(&self, member_id: &str) -> Option<String> {
        lock(&self.announced).get(member_id)?.serial.clone()
    }

    /// Forget an announced join (decided).
    pub fn forget(&self, member_id: &str) {
        lock(&self.announced).remove(member_id);
    }

    /// The announced joins, as listed.
    pub fn announced(&self, now: i64) -> Vec<PendingMember> {
        lock(&self.announced)
            .iter()
            .filter(|(_, entry)| entry.expires_at > now)
            .map(|(member_id, entry)| PendingMember {
                member_id: member_id.clone(),
                kind: kind_of(member_id),
                fingerprint: pu_core::mesh::join::fingerprint(member_id),
                name: entry.name.clone(),
                at: entry.at,
                expires_at: entry.expires_at,
                via: entry.via.clone(),
                returning: None,
                needs_update: entry.needs_update.then_some(true),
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

    /// Start deciding `member_id` here; `None` while another decision of it
    /// runs. The guard ends it.
    pub fn deciding(&self, member_id: &str) -> Option<Deciding> {
        lock(&self.deciding)
            .insert(member_id.to_string())
            .then(|| Deciding {
                set: self.deciding.clone(),
                member_id: member_id.to_string(),
            })
    }

    /// The lease on `member_id` ends (it was decided).
    pub fn release(&self, member_id: &str) {
        lock(&self.claims).remove(member_id);
    }
}

/// One decision of a join in progress ([`Enrolment::deciding`]).
pub struct Deciding {
    set: Arc<Mutex<std::collections::HashSet<String>>>,
    member_id: String,
}

impl Drop for Deciding {
    fn drop(&mut self) {
        lock(&self.set).remove(&self.member_id);
    }
}

/// Whether an admin that claimed a join at `claimed_at` may still sign it:
/// only while the lease outlasts the signing and the delivery, so it can't
/// run out and pass to another admin meanwhile (#578 review 7).
pub(crate) fn may_sign(claimed_at: Instant) -> bool {
    claimed_at.elapsed() + 2 * CALL_DEADLINE < CLAIM_LEASE
}

/// The kind a member ID says it is: `m-` or `d-`, part of what the ID is
/// derived from, so the signed request can't disagree.
fn kind_of(member_id: &str) -> MemberKind {
    if member_id.starts_with("m-") {
        MemberKind::Computer
    } else {
        MemberKind::Device
    }
}

/// The open joins held here, as listed.
pub fn listed(entry: &PendingJoin) -> PendingMember {
    PendingMember {
        member_id: entry.member_id.clone(),
        kind: entry.kind,
        fingerprint: pu_core::mesh::join::fingerprint(&entry.member_id),
        name: entry.name.clone(),
        at: entry.at,
        expires_at: entry.expires_at,
        via: entry.via.clone(),
        returning: None,
        needs_update: needs_update(entry).then_some(true),
    }
}

/// Whether the joiner's PurePoint can't read added admins (plan A25).
fn needs_update(entry: &PendingJoin) -> bool {
    entry
        .request()
        .is_ok_and(|request| !request.reads_added_admins())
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

/// Serve one `pu-enroll/1` session (after TLS). `slot` is C48's
/// in-flight slot, given back once the request is decided on: a long poll
/// holds no slot (#578 review 4), and there is one per held join.
pub(crate) async fn serve<S>(
    engine: Arc<Engine>,
    tls: S,
    address: SocketAddr,
    via_hub: Option<String>,
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
    hint: Option<String>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (read, mut write) = tokio::io::split(tls);
    let mut read = BufReader::new(read);
    let audit = |member: &str, outcome: &str| {
        let via = via_hub
            .as_deref()
            .map(|hub| format!(" via_hub={}", pu_core::audit::field(hub)))
            .unwrap_or_default();
        engine.mesh_audit(format!(
            "session=- event=enrol peer={} address={} alpn=pu-enroll/1 outcome={}{via}",
            pu_core::audit::field(member),
            pu_core::audit::field(&address.to_string()),
            pu_core::audit::field(outcome)
        ));
    };
    let refuse = |reason: Reason| ToDevice::JoinRefused {
        reason: reason.as_str().into(),
    };
    let Some((token, request)) = read_enroll(&mut read, REQUEST_DEADLINE).await else {
        audit("-", "error:malformed");
        let _ = send(&mut write, &refuse(Reason::Malformed)).await;
        return;
    };
    let mut admitted = admit(&engine, token.as_deref(), hint.as_deref(), &request);
    // A removed machine's key is barred for good, and it may only learn so
    // here: it makes a new key and asks once more. The token it spent on
    // this session is still this session's (V8).
    if let Err((member, Reason::Revoked)) = &admitted
        && token.is_some()
        && kind_of(member) == MemberKind::Computer
    {
        audit(member, "error:revoked");
        let _ = send(&mut write, &refuse(Reason::Revoked)).await;
        let Some((again, request)) = read_enroll(&mut read, NEW_KEY_DEADLINE).await else {
            return;
        };
        admitted = if again == token {
            admit_request(
                &engine,
                MemberKind::Computer,
                token.as_deref(),
                &request,
                super::unix_now(),
            )
        } else {
            Err(("-".into(), Reason::Token))
        };
    }
    drop(slot);
    let entry = match admitted {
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
    if !engine.mesh_is_admin() && entry.is_open() {
        announce(&engine, &entry);
    }
    let (poll, ended) = engine.mesh_enrolment().poll_start(&entry.member_id);
    let answer = long_poll(&engine, &entry, &mut read, &mut write, &ended).await;
    engine.mesh_enrolment().poll_end(&entry.member_id, poll);
    if let Some(answer) = answer {
        let outcome = match &answer {
            ToDevice::JoinApproved { .. } => "approved",
            ToDevice::JoinRefused { .. } => "refused",
            ToDevice::JoinExpired => "expired",
            ToDevice::JoinPending { .. } => "pending",
        };
        let sent = send(&mut write, &answer).await.is_ok();
        audit(&entry.member_id, outcome);
        // The outcome stays until the device says it has it, so a session
        // lost on the way gets it again on its redial (ruling 30).
        let done = match outcome {
            "pending" => false,
            "expired" => true,
            _ => sent && received(&mut read).await,
        };
        if done {
            if let Some(store) = engine.mesh_store_if_any() {
                let _ = store.pending_remove(&entry.member_id);
            }
            engine.mesh_enrolment().unhold(&entry.member_id);
            if outcome != "expired" {
                audit(&entry.member_id, "received");
            }
        }
    }
    let _ = write.shutdown().await;
}

/// One `enroll` line within `deadline`: its token and request.
async fn read_enroll<R: AsyncRead + Unpin>(
    read: &mut BufReader<R>,
    deadline: Duration,
) -> Option<(Option<String>, serde_json::Value)> {
    let mut line = Vec::new();
    let mut limited = read.take(MAX_LINE + 1);
    match tokio::time::timeout(deadline, limited.read_until(b'\n', &mut line)).await {
        Ok(Ok(n)) if n > 0 && (n as u64) <= MAX_LINE => {
            match serde_json::from_slice::<FromDevice>(&line).ok()? {
                FromDevice::Enroll { token, request } => Some((token, request)),
                FromDevice::JoinReceived => None,
            }
        }
        _ => None,
    }
}

/// Whether the device confirms its outcome with `join_received` in time.
async fn received<R: AsyncRead + Unpin>(read: &mut BufReader<R>) -> bool {
    let mut line = Vec::new();
    let mut limited = read.take(MAX_LINE + 1);
    matches!(
        tokio::time::timeout(RECEIPT_DEADLINE, limited.read_until(b'\n', &mut line)).await,
        Ok(Ok(n)) if n > 0 && (n as u64) <= MAX_LINE
            && matches!(serde_json::from_slice(&line), Ok(FromDevice::JoinReceived))
    )
}

/// The checks before a join is held (C46, rulings 4 and 22): the entry, or
/// the member (when known) and why not. `hint` is the redial hint the
/// ClientHello named (ruling 32): a redial reaches only the join it names.
fn admit(
    engine: &Engine,
    token: Option<&str>,
    hint: Option<&str>,
    request: &serde_json::Value,
) -> Result<PendingJoin, (String, Reason)> {
    let now = super::unix_now();
    let refused = |member: &str, reason| Err((member.to_string(), reason));
    let (canonical, signed) = parse_request(request)?;
    let member = signed.request.member_id.clone();
    let Some(store) = engine.mesh_store_if_any() else {
        return refused(&member, Reason::Token);
    };
    // The entry holding exactly this request, named by its hint.
    let held = |hint: Option<&str>| {
        let named = |entry: &PendingJoin| match (entry.redial_hint.as_deref(), hint) {
            (Some(held), Some(hint)) => same_hint(held, hint),
            // An entry from before ruling 32 has none, and is reached only
            // while an invite is live, with none named.
            (None, None) => true,
            _ => false,
        };
        let entry = store.pending_get(&member, now).ok().flatten()?;
        if entry.request_json != canonical || !named(&entry) {
            return None;
        }
        engine.mesh_enrolment().hold(
            &entry.member_id,
            entry.expires_at,
            entry.redial_hint.as_deref(),
        );
        Some(entry)
    };
    match token {
        // The token is spent before anything else is checked (ruling 4).
        Some(text) => match engine.mesh_enrolment().spend(text, now) {
            Ok(kind) => admit_request(engine, kind, token, request, now),
            // A machine whose session was lost before it heard its join is
            // held asks again the same way, and gets that join (V8).
            Err(Reason::Used) => held(pu_core::mesh::invite::redial_hint(text).as_deref())
                .ok_or((member, Reason::Used)),
            Err(reason) => refused(&member, reason),
        },
        None => held(hint).ok_or((member, Reason::Token)),
    }
}

/// A request's canonical text and what it says.
fn parse_request(
    request: &serde_json::Value,
) -> Result<(String, SignedJoinRequest), (String, Reason)> {
    let malformed = || ("-".to_string(), Reason::Malformed);
    let canonical = canonical(request).ok_or_else(malformed)?;
    let signed = serde_json::from_value(request.clone()).map_err(|_| malformed())?;
    Ok((canonical, signed))
}

/// The checks on a request whose `token`, for a `kind`, this session just
/// spent; the join is then held.
fn admit_request(
    engine: &Engine,
    kind: MemberKind,
    token: Option<&str>,
    request: &serde_json::Value,
    now: i64,
) -> Result<PendingJoin, (String, Reason)> {
    let refused = |member: &str, reason| Err((member.to_string(), reason));
    let (canonical, signed) = parse_request(request)?;
    let member = signed.request.member_id.clone();
    let Some(store) = engine.mesh_store_if_any() else {
        return refused(&member, Reason::Token);
    };
    if let Err(error) = signed.verify(now) {
        let reason = if pu_core::mesh::join::check_member_name(&signed.request.name).is_err() {
            Reason::Name
        } else if !pu_core::mesh::join::within_skew(signed.request.issued_at, now) {
            Reason::Time
        } else {
            Reason::Proof
        };
        tracing::debug!(%error, member, "an enrolment request was refused");
        return refused(&member, reason);
    }
    // Not what the invite is for: told now, not held for a day (#578 review
    // 8). A B2 device (its Secure Enclave key beside the TLS key) is held
    // like any other since C45 (ruling 34).
    if signed.request.kind != kind {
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
        // A machine that left comes back with the key it kept: the admin's
        // approval gives it a new certificate (V8).
        if kind == MemberKind::Device && policy.member(&member).is_some() {
            return refused(&member, Reason::Member);
        }
        if kind == MemberKind::Computer
            && pu_core::mesh::store::name_holder(&policy, &signed.request.name, &member).is_some()
        {
            return refused(&member, Reason::NameTaken);
        }
    }
    let Ok(identity) = engine.mesh_identity() else {
        return refused(&member, Reason::Token);
    };
    let mut entry = PendingJoin::new(canonical, &signed, &identity.me.member_id, now);
    // What its redial will name it by (ruling 32).
    entry.redial_hint = token.and_then(pu_core::mesh::invite::redial_hint);
    match store.pending_add(&entry, now) {
        Ok(Ok(held)) => {
            // Offered for its redial from now on (ruling 22), as the store
            // holds it: a re-enrolment's new hint, a redial's kept one.
            engine.mesh_enrolment().hold(
                &held.member_id,
                held.expires_at,
                held.redial_hint.as_deref(),
            );
            // A new join for `SubscribeMesh` (ruling 31).
            engine.mesh_pending_changed();
            Ok(held)
        }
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
    ended: &tokio::sync::Notify,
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
            Some(PendingOutcome::Approved { bundle }) => return Some(approved(*bundle)),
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
            // A newer session for this join took over.
            () = ended.notified() => return None,
            () = &mut end => return Some(pending),
        }
    }
}

fn approved(bundle: JoinBundle) -> ToDevice {
    ToDevice::JoinApproved {
        member_cert_pem: bundle.member_cert_pem,
        root_cert_pem: bundle.root_cert_pem,
        policy_envelope: Box::new(bundle.policy_envelope),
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
        needs_update: needs_update(entry),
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
            needs_update: needs_update(entry),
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

/// Sweep expired joins and take the held ones, with their redial hints,
/// from the store (ruling 32).
pub(crate) fn sweep(engine: &Engine) {
    let Some(store) = engine.mesh_store_if_any() else {
        return;
    };
    let now = super::unix_now();
    let _ = store.pending_sweep(now);
    if let Ok(held) = store.pending_held(now) {
        engine.mesh_enrolment().set_held(
            held.into_iter()
                .map(|e| (e.member_id, e.expires_at, e.redial_hint)),
        );
    }
}

/// Sweep expired joins and announce the open ones again, every
/// [`UPKEEP`], for the engine's life. A join expiring between ticks leaves
/// `SubscribeMesh`'s list as it expires (ruling 31).
pub(crate) async fn upkeep(engine: std::sync::Weak<Engine>) {
    let mut tick = tokio::time::interval(UPKEEP);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let expiry = engine
            .upgrade()
            .and_then(|engine| engine.mesh_pending_next_expiry())
            .map(|at| Duration::from_secs(at.saturating_sub(super::unix_now()).max(0) as u64 + 1));
        tokio::select! {
            _ = tick.tick() => {}
            () = async {
                match expiry {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                engine.mesh_pending_changed();
                continue;
            }
        }
        let Some(engine) = engine.upgrade() else {
            return;
        };
        sweep(&engine);
        engine.mesh_pending_changed();
        engine.announce_held_joins();
        // The hub's project settings, for a computer that was away when it
        // pushed them (MESH-PROJ.6).
        engine.project_settings_sync().await;
    }
}

/// One request to `member` over the router, and its answer line.
pub(crate) async fn call(
    engine: &Arc<Engine>,
    member: &str,
    request: &Request,
) -> Result<Response, super::peer::PeerError> {
    call_sent(engine, member, request)
        .await
        .map_err(|(error, _)| error)
}

/// [`call`], and on failure whether the request was written (so it may
/// have arrived) or certainly never left.
pub(crate) async fn call_sent(
    engine: &Arc<Engine>,
    member: &str,
    request: &Request,
) -> Result<Response, (super::peer::PeerError, bool)> {
    let unreachable = |message: String| {
        super::peer::PeerError::new(crate::engine_state::codes::PEER_UNREACHABLE, message)
    };
    let sent = std::sync::atomic::AtomicBool::new(false);
    let asked = tokio::time::timeout(CALL_DEADLINE, async {
        let route = engine.mesh_route(member).await?;
        let (read, mut write, _in_use) = route.open().await?;
        let mut line = serde_json::to_vec(request).map_err(|e| unreachable(e.to_string()))?;
        line.push(b'\n');
        super::peer::send_request_line(&mut write, &line, member)
            .await
            .inspect_err(|error| {
                let left = error.code == crate::engine_state::codes::ANSWER_LOST;
                sent.store(left, std::sync::atomic::Ordering::Relaxed);
            })?;
        sent.store(true, std::sync::atomic::Ordering::Relaxed);
        let lost = || super::peer::PeerError::answer_lost(member);
        let mut answer = String::new();
        BufReader::new(read)
            .take(4 * 1024 * 1024)
            .read_line(&mut answer)
            .await
            .map_err(|_| lost())?;
        serde_json::from_str::<Response>(answer.trim()).map_err(|_| lost())
    })
    .await;
    let sent = sent.load(std::sync::atomic::Ordering::Relaxed);
    let asked = asked.unwrap_or_else(|_| {
        Err(if sent {
            super::peer::PeerError::answer_lost(member)
        } else {
            unreachable(format!("{member} did not answer in time"))
        })
    });
    asked.map_err(|error| (error, sent))
}

#[cfg(test)]
#[path = "enroll_tests.rs"]
mod tests;
