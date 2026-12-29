//! The link to the hub (C35, C36 Rev 2.7): both ends.
//!
//! - Every member whose policy names a hub, other than the hub itself,
//!   keeps one outbound link: a mutually authenticated TLS 1.3 session,
//!   ALPN `pu-hub/2`, SNI the hub's own name, carrying the MACH-013 mux.
//!   Its one channel is control (ruling 1: the link carries no
//!   operations), with JSON lines: the `hub_hello` each way, then
//!   presence, policy and dial-back messages.
//! - The splice key (ruling 3) is exported from the link's TLS session
//!   (RFC 8446 exporter, label [`EXPORTER_LABEL`]), so neither side stores
//!   one, and a dial-back for an earlier link's splice can't match.
//! - A member reconnects with MACH-016's backoff (1, 2, 4, 8, then 15 s,
//!   equal jitter). A policy change, waking from sleep and a change of
//!   interface addresses reset it and dial at once. Losing the hub never
//!   stops this computer's agents or direct routes.
//! - The hub keeps one link per member (the newest wins), pushes presence
//!   on every change, and hands policies on: either side that sees a newer
//!   version pulls it and applies it through C19's checks, so a hub can
//!   withhold a policy but never forge or roll one back.

use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::Duration;

use pu_core::mesh::policy::Envelope;
use pu_core::mesh::root::{MemberCert, MemberKind};
use pu_core::protocol::PresenceEntry;
use pu_transport::budget::{Charge, Member};
use pu_transport::mux::{self, ChannelAccount, ClientConfig, MuxClient, MuxReader, MuxStream};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::mpsc;

use super::peer::{Hello, PeerError, negotiate, write_json};
use crate::engine::Engine;
use crate::engine_state::codes::{
    HUB_UNREACHABLE, NOT_THE_HUB, PEER_IDENTITY, PEER_UNREACHABLE, PEER_VERSION,
};

/// The TLS exporter label the splice key comes from (ruling 3).
pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-pu-splice";
/// The link's features: presence, policy hand-on, dial-back.
pub const FEATURES: &[&str] = &["presence", "policy_push", "dial_back", "join_pending"];
/// How long a link stands before held joins are announced on it.
pub(super) const ANNOUNCE_AFTER: Duration = Duration::from_secs(2);
/// Reported edge addresses kept per member (C36).
pub const MAX_ADDRESSES: usize = 8;
/// Waiting for the other side's `hub_hello`.
const HELLO_DEADLINE: Duration = Duration::from_secs(5);
/// How often a member checks its own addresses, and for a wake.
const TICK: Duration = Duration::from_secs(5);
/// When a hub stops being the hub, its links get the new policy first.
pub const HANDOVER_GRACE: Duration = Duration::from_secs(2);

/// The splice key of one link.
use pu_core::mesh::policy::{Rank, Standing};

pub type SpliceKey = [u8; 32];

/// One control line on a link, either way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Control {
    HubHello {
        versions: Vec<u32>,
        features: Vec<String>,
        member_id: String,
        mesh_id: String,
        /// Where the sender's policy stands (MESH-ISSUE.23).
        policy: Standing,
    },
    /// Member to hub: its bound edge addresses (C36), and the interfaces
    /// it can be woken on (C51).
    PresenceUpdate {
        addresses: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        wake: Vec<pu_core::mesh::wake::WakeTarget>,
    },
    /// Hub to member: everyone linked, and where.
    Presence { members: Vec<PresenceEntry> },
    /// Either way: a newer policy is here, ranked by admin epoch then
    /// version (MESH-ISSUE.23).
    PolicyAvailable { policy: Standing },
    /// Either way: send me your policy.
    PolicyGet,
    /// Either way: a policy envelope, checked by the receiver (C19).
    Policy { envelope: Envelope },
    /// Hub to member: connect back for a splice (C34).
    DialBack { splice: String, source: String },
    /// Member to hub: the dial-back was refused by this computer's C25
    /// caps (ruling 7): `PEER_BUSY`.
    DialBackRefused { splice: String, code: String },
    /// A computer the policy doesn't name the hub, to a member linking to
    /// it: this is no link, only one policy exchange before it closes
    /// (ruling 13, MESH-ISSUE.48).
    NotTheHub { policy: Rank },
    /// A device join waiting for an admin (C46, Rev 2.8.5 ruling 23).
    /// Member to hub: one it holds (`via` left out: the hub sets it to the
    /// link's member). Hub to each linked admin: with `via`, the holder.
    JoinPending {
        member_id: String,
        name: String,
        at: i64,
        expires_at: i64,
        /// Its PurePoint can't read added admins (plan A25).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        needs_update: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        via: Option<String>,
    },
}

impl Control {
    pub(super) fn hello(identity: &super::Identity) -> Self {
        let hello = Hello::ours(identity);
        Self::HubHello {
            versions: hello.versions,
            features: FEATURES.iter().map(|f| f.to_string()).collect(),
            member_id: hello.member_id,
            mesh_id: hello.mesh_id,
            policy: hello.policy,
        }
    }
}

/// Check the other side's `hub_hello` against its certificate (C22's
/// rules): the identity echoes TLS, and a version is in common.
fn agree(ours: &Control, theirs: &Control, peer: &MemberCert) -> Result<Standing, PeerError> {
    let as_hello = |control: &Control| match control {
        Control::HubHello {
            versions,
            features,
            member_id,
            mesh_id,
            policy,
        } => Some(Hello {
            versions: versions.clone(),
            features: features.clone(),
            member_id: member_id.clone(),
            mesh_id: mesh_id.clone(),
            policy: policy.clone(),
        }),
        _ => None,
    };
    let (Some(ours), Some(theirs)) = (as_hello(ours), as_hello(theirs)) else {
        return Err(PeerError::new(PEER_VERSION, "not a hub hello"));
    };
    negotiate(&ours, &theirs, peer)?;
    Ok(theirs.policy)
}

/// The splice key of a link's TLS session (ruling 3).
pub(crate) fn exported<D>(conn: &rustls::ConnectionCommon<D>) -> Result<SpliceKey, PeerError> {
    let mut key = [0u8; 32];
    conn.export_keying_material(&mut key, EXPORTER_LABEL, None)
        .map_err(|e| PeerError::new(PEER_UNREACHABLE, format!("no splice key: {e}")))?;
    Ok(key)
}

// ---- The member's side ----

/// What this member knows of its link (for `MeshStatus` and C38).
#[derive(Default)]
pub struct LinkState {
    inner: std::sync::Mutex<LinkInner>,
    /// Splice IDs this member already dialled back for (C39 case 9): a
    /// hub that repeats one gets nothing, so one client's hello is never
    /// served twice. Bounded; the oldest are forgotten.
    splices_seen: std::sync::Mutex<std::collections::VecDeque<String>>,
}

/// Splice IDs remembered against repeats.
const SPLICES_REMEMBERED: usize = 1024;

#[derive(Default, Clone)]
struct LinkInner {
    hub: Option<String>,
    address: Option<SocketAddr>,
    since: Option<i64>,
    presence: Vec<PresenceEntry>,
    key: Option<SpliceKey>,
    sender: Option<mpsc::Sender<Control>>,
    /// The policy the hub last said it holds (its hello, then each
    /// `policy_available`). It can stand lower than one before: a founding
    /// admin's replaces a stopped admin's of a higher version.
    hub_policy: Standing,
}

impl LinkState {
    fn lock(&self) -> std::sync::MutexGuard<'_, LinkInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `(hub, linked since)` while a link is up.
    pub fn linked(&self) -> Option<(String, i64)> {
        let inner = self.lock();
        Some((inner.hub.clone()?, inner.since?))
    }

    /// The members the hub last reported (empty when not linked).
    pub fn presence(&self) -> Vec<PresenceEntry> {
        self.lock().presence.clone()
    }

    /// What a dial-back needs (C34): the hub's member ID, the address the
    /// link reached it at, and the link's splice key.
    pub fn dial_back_target(&self) -> Option<(String, SocketAddr, SpliceKey)> {
        let inner = self.lock();
        Some((inner.hub.clone()?, inner.address?, inner.key?))
    }

    /// Send `control` to the hub over the current link.
    pub fn send(&self, control: Control) -> Result<(), PeerError> {
        let sender = self.lock().sender.clone();
        match sender {
            Some(sender) => sender.try_send(control).map_err(|_| {
                PeerError::new(HUB_UNREACHABLE, "the link to the hub is busy or down")
            }),
            None => Err(PeerError::new(
                HUB_UNREACHABLE,
                "this machine has no link to the hub",
            )),
        }
    }

    fn up(
        &self,
        hub: &str,
        address: SocketAddr,
        key: SpliceKey,
        sender: mpsc::Sender<Control>,
        hub_policy: Standing,
    ) {
        *self.lock() = LinkInner {
            hub: Some(hub.to_string()),
            address: Some(address),
            since: Some(super::unix_now()),
            presence: Vec::new(),
            key: Some(key),
            sender: Some(sender),
            hub_policy,
        };
    }

    /// The hub, and where its policy stands as far as the link has said,
    /// while a link is up: a recovery-key change, or making an admin, waits
    /// until this computer has heard of it (MESH-ISSUE.23).
    pub fn hub_policy(&self) -> Option<(String, Standing)> {
        let inner = self.lock();
        Some((inner.hub.clone()?, inner.hub_policy.clone()))
    }

    pub(crate) fn heard(&self, policy: &Standing) {
        self.lock().hub_policy = policy.clone();
    }

    /// Whether `splice` is new: `false` for one already dialled back for.
    pub fn first_dial_back(&self, splice: &str) -> bool {
        let mut seen = self.splices_seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.iter().any(|known| known == splice) {
            return false;
        }
        if seen.len() >= SPLICES_REMEMBERED {
            seen.pop_front();
        }
        seen.push_back(splice.to_string());
        true
    }

    fn down(&self) {
        *self.lock() = LinkInner::default();
    }

    fn set_presence(&self, presence: Vec<PresenceEntry>) {
        self.lock().presence = presence;
    }
}

/// Where the policy in force says to link: the hub's member ID and its
/// addresses; `None` when there is no hub or this computer is it.
fn link_target(engine: &Engine) -> Option<(String, Vec<String>)> {
    let policy = engine.mesh_policy()?;
    let me = engine.mesh_identity().ok()?.me.member_id;
    let hub = policy.hub.clone()?;
    (hub != me && !policy.hub_addresses.is_empty()).then(|| (hub, policy.hub_addresses.clone()))
}

/// MACH-016's backoff: 1, 2, 4, 8, then 15 s, with equal jitter.
pub fn backoff(attempt: u32) -> Duration {
    let step = [1u64, 2, 4, 8, 15][attempt.min(4) as usize];
    let half = step * 500;
    Duration::from_millis(half + rand::random_range(0..=half))
}

/// How long after the policy names a new hub a refused link retries every
/// [`MOVE_RETRY`] rather than backing off (MESH-ISSUE.47). The new hub
/// refuses links until the move reaches it from the old hub, moments later;
/// members that heard first would otherwise be seconds into their backoff,
/// with no change left to wake them, when it can take them.
pub const MOVE_WINDOW: Duration = Duration::from_secs(10);

/// A refused link's retry within [`MOVE_WINDOW`], with equal jitter.
const MOVE_RETRY: Duration = Duration::from_millis(250);

/// How long to wait after a failed link, and the next backoff attempt:
/// a quick retry while a hub move is recent, else MACH-016's backoff.
fn after_failure(attempt: u32, since_move: Option<Duration>) -> (Duration, u32) {
    if since_move.is_some_and(|since| since < MOVE_WINDOW) {
        let half = MOVE_RETRY.as_millis() as u64 / 2;
        let wait = Duration::from_millis(half + rand::random_range(0..=half));
        return (wait, attempt);
    }
    (backoff(attempt), attempt.saturating_add(1))
}

/// Keep this member's link to the hub while the engine lives (C35).
pub async fn run(engine: Weak<Engine>) {
    let mut attempt = 0u32;
    // The hub the policy named at the last attempt, and when it last moved.
    let mut named: Option<String> = None;
    let mut moved_at: Option<tokio::time::Instant> = None;
    loop {
        let Some(strong) = engine.upgrade() else {
            return;
        };
        let mut changed = strong.mesh_changes();
        let hub = strong.mesh_policy().and_then(|policy| policy.hub.clone());
        if named.is_some() && hub.is_some() && hub != named {
            moved_at = Some(tokio::time::Instant::now());
        }
        named = hub;
        let target = link_target(&strong);
        let outcome = match target {
            Some((hub, addresses)) => Some(connect_and_serve(&strong, &hub, &addresses).await),
            None => None,
        };
        strong.mesh_link().down();
        let wait = match outcome {
            // No hub to link to: wait for the policy to change.
            None => None,
            Some(Ok(())) => {
                attempt = 0;
                Some(backoff(0))
            }
            Some(Err(error)) => {
                tracing::debug!(%error, attempt, "the link to the hub failed");
                let (wait, next) = after_failure(attempt, moved_at.map(|at| at.elapsed()));
                attempt = next;
                Some(wait)
            }
        };
        drop(strong);
        if wait_to_retry(&mut changed, wait).await {
            attempt = 0;
        }
    }
}

/// Wait `wait` (or forever), ending early on a mesh change, a wake from
/// sleep or new interface addresses (MACH-016). Returns whether an event
/// ended it, which resets the backoff.
pub(crate) async fn wait_to_retry(
    changed: &mut tokio::sync::watch::Receiver<u64>,
    wait: Option<Duration>,
) -> bool {
    let deadline = wait.map(|wait| tokio::time::Instant::now() + wait);
    let mut addresses = super::edge::interface_addresses();
    loop {
        let wall = std::time::SystemTime::now();
        let tick = tokio::time::sleep(TICK);
        tokio::select! {
            changed = changed.changed() => return changed.is_ok(),
            () = tick => {
                // A wake: the wall clock moved on far more than the tick.
                let slept = wall.elapsed().unwrap_or_default();
                let now = super::edge::interface_addresses();
                if slept > TICK * 2 || now != addresses {
                    return true;
                }
                addresses = now;
            }
            () = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => return false,
        }
    }
}

/// Connect to the hub at one of `addresses` and serve the link until it
/// ends. `Ok` when an established link ended; `Err` when none was made.
/// Each address gets the whole setup (TCP, TLS, mux, hello) within one
/// deadline; a failure anywhere moves on to the next address.
async fn connect_and_serve(
    engine: &Arc<Engine>,
    hub: &str,
    addresses: &[String],
) -> Result<(), PeerError> {
    let identity = engine.mesh_identity().map_err(super::route::refusal)?;
    // The target this attempt was started for (P4 gate): a link to a hub
    // the policy has since moved away from is never published.
    let target = link_target(engine);
    let mut errors = Vec::new();
    for address in addresses {
        let resolved =
            match tokio::time::timeout(LOOKUP_DEADLINE, tokio::net::lookup_host(address)).await {
                Ok(Ok(found)) => found.collect::<Vec<SocketAddr>>(),
                Ok(Err(error)) => {
                    errors.push(format!("{address}: {error}"));
                    continue;
                }
                Err(_) => {
                    errors.push(format!("{address}: no DNS answer"));
                    continue;
                }
            };
        for socket in resolved {
            let setup =
                tokio::time::timeout(SETUP_DEADLINE, open(engine, &identity, hub, socket)).await;
            match setup {
                Ok(Ok(mut link)) => {
                    if link_target(engine) != target {
                        // This member counts as linked there already, and may
                        // be the only one that knows of the move.
                        tell_the_old_hub(engine, hub, &mut link.lines, &mut link.write).await;
                        link.mux.close();
                        return Err(PeerError::new(
                            HUB_UNREACHABLE,
                            "the hub moved while linking",
                        ));
                    }
                    return serve_member(engine, link, target).await;
                }
                Ok(Err(error)) => errors.push(error.to_string()),
                Err(_) => errors.push(format!("{socket}: no link within {SETUP_DEADLINE:?}")),
            }
        }
    }
    Err(PeerError::new(
        HUB_UNREACHABLE,
        format!("no hub address answered: {}", errors.join("; ")),
    ))
}

/// A DNS answer for a hub address (P4 gate, ruling f).
pub const LOOKUP_DEADLINE: Duration = Duration::from_secs(2);
/// TCP, TLS, the mux greeting, the control channel and both hellos.
const SETUP_DEADLINE: Duration = Duration::from_secs(10);
/// The longest control line on a link: a presence list of 256 members.
const LINE_LIMIT: u64 = 1024 * 1024;
/// What of a line is read before its memory is asked for.
const SHORT_LINE: usize = 8 * 1024;

/// An established link, its hello done.
struct Opened {
    mux: MuxClient,
    hub: MemberCert,
    key: SpliceKey,
    address: SocketAddr,
    lines: mpsc::Receiver<Line>,
    write: pu_transport::mux::MuxWriter,
    /// Where the hub's policy stands, from its hello.
    hub_policy: Standing,
}

async fn open(
    engine: &Arc<Engine>,
    identity: &super::Identity,
    hub: &str,
    address: SocketAddr,
) -> Result<Opened, PeerError> {
    let unreachable =
        |e: &dyn std::fmt::Display| PeerError::new(PEER_UNREACHABLE, format!("{address}: {e}"));
    let tcp = tokio::net::TcpStream::connect(address)
        .await
        .map_err(|e| unreachable(&e))?;
    let _ = tcp.set_nodelay(true);
    let config = super::edge::client_config_for(
        &identity.trust,
        &identity.me,
        hub,
        super::edge::system_clock(),
        super::ALPN_HUB,
    )
    .map_err(|e| PeerError::new(PEER_UNREACHABLE, e.to_string()))?;
    let name = rustls::pki_types::ServerName::try_from(super::server_name(hub))
        .map_err(|e| PeerError::new(PEER_IDENTITY, e.to_string()))?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| super::route::classify(&address.to_string(), &e))?;
    if tls.get_ref().1.alpn_protocol() != Some(super::ALPN_HUB) {
        return Err(PeerError::new(
            PEER_VERSION,
            "the hub did not select pu-hub/2",
        ));
    }
    let cert = super::verify::peer_member(
        &identity.trust,
        tls.get_ref().1.peer_certificates(),
        super::unix_now(),
    )
    .map_err(|e| PeerError::new(PEER_IDENTITY, e.to_string()))?;
    if cert.member_id != hub || cert.kind != MemberKind::Computer {
        return Err(PeerError::new(
            PEER_IDENTITY,
            "the link answered as another member",
        ));
    }
    engine.admit_peer(&cert).map_err(super::route::refusal)?;
    let key = exported::<rustls::client::ClientConnectionData>(tls.get_ref().1)?;
    let (read, write) = tokio::io::split(tls);
    let mux = MuxClient::handshake(
        read,
        write,
        ClientConfig::new(Member::standalone(super::CONTROL_BUDGET)),
    )
    .await
    .map_err(|e| unreachable(&e))?;
    let setup = async {
        let (read, mut write) = mux.open().await.map_err(|e| unreachable(&e))?;
        let mut lines = control_lines(BufReader::new(read));
        let ours = Control::hello(identity);
        write_json(&mut write, &ours)
            .await
            .map_err(|e| unreachable(&e))?;
        let theirs = lines
            .recv()
            .await
            .ok_or_else(|| PeerError::new(PEER_UNREACHABLE, "the hub sent no hello"))?;
        let theirs: Control = serde_json::from_str(theirs.trim())
            .map_err(|e| PeerError::new(PEER_VERSION, format!("not a hub hello: {e}")))?;
        let hub_policy = agree(&ours, &theirs, &cert)?;
        Ok::<_, PeerError>((lines, write, hub_policy))
    };
    match setup.await {
        Ok((lines, write, hub_policy)) => Ok(Opened {
            mux,
            hub: cert,
            key,
            address,
            lines,
            write,
            hub_policy,
        }),
        Err(error) => {
            mux.close();
            Err(error)
        }
    }
}

/// One control line, charged to the sender's budget until it is dropped.
pub(crate) struct Line {
    text: String,
    _charge: Option<Charge>,
}

impl std::ops::Deref for Line {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.text.fmt(f)
    }
}

/// The lines of a control channel, each charged to the channel's budget from
/// before it is held until it is dropped: a sender whose lines aren't handled
/// yet waits.
pub(super) fn control_lines(read: BufReader<MuxReader>) -> mpsc::Receiver<Line> {
    let account = read.get_ref().account();
    read_lines(read, Some(account))
}

/// The lines of `read`, read in a task of their own so that a partial line is
/// never lost to another `select!` branch winning mid-line (P4 gate). The
/// channel closes at the end of the stream, on an error, or on a line over
/// [`LINE_LIMIT`].
pub(super) fn read_lines<R: AsyncRead + Unpin + Send + 'static>(
    mut read: BufReader<R>,
    account: Option<ChannelAccount>,
) -> mpsc::Receiver<Line> {
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        loop {
            let line = tokio::select! {
                line = read_line(&mut read, account.as_ref()) => line,
                // Nobody is listening: let go of the stream.
                () = tx.closed() => return,
            };
            let Some(line) = line else { return };
            if tx.send(line).await.is_err() {
                return;
            }
        }
    });
    rx
}

/// The next line, or `None` when there are no more. One over [`SHORT_LINE`]
/// waits for its memory before the rest of it is read.
async fn read_line<R: AsyncRead + Unpin>(
    read: &mut BufReader<R>,
    account: Option<&ChannelAccount>,
) -> Option<Line> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};
    let mut line = Vec::new();
    let short = SHORT_LINE as u64;
    read.take(short).read_until(b'\n', &mut line).await.ok()?;
    let mut charge = None;
    if line.len() == SHORT_LINE && !line.ends_with(b"\n") {
        let place = match account {
            Some(account) => Some(account.clone().reserve_line(LINE_LIMIT as usize).await),
            None => None,
        };
        let mut rest = read.take(LINE_LIMIT - short);
        rest.read_until(b'\n', &mut line).await.ok()?;
        charge = place.map(|place| place.read(line.len()));
    } else if let Some(account) = account {
        charge = Some(account.reserve(line.len()).await);
    }
    // The end of the stream, one cut short, or one over the limit.
    if !line.ends_with(b"\n") {
        return None;
    }
    Some(Line {
        text: String::from_utf8(line).ok()?,
        _charge: charge,
    })
}

/// How long until a certificate expiring at `expires_at` (unix seconds).
fn until_expiry(expires_at: i64) -> Duration {
    Duration::from_secs(u64::try_from(expires_at.saturating_sub(super::unix_now())).unwrap_or(0))
}

async fn serve_member(
    engine: &Arc<Engine>,
    link: Opened,
    target: Option<(String, Vec<String>)>,
) -> Result<(), PeerError> {
    let Opened {
        mux,
        hub,
        key,
        address,
        mut lines,
        mut write,
        hub_policy,
    } = link;
    let unreachable = |e: &dyn std::fmt::Display| PeerError::new(PEER_UNREACHABLE, e.to_string());
    let (tx, mut rx) = mpsc::channel::<Control>(64);
    engine
        .mesh_link()
        .up(&hub.member_id, address, key, tx, hub_policy.clone());
    engine.mesh_spread().note(&hub.member_id, &hub_policy);
    tracing::info!(hub = %hub.member_id, "linked to the mesh hub");
    // Joins held here reach admins linked now (ruling 23), once the link
    // has stood a moment: a computer that is no longer the hub answers a
    // link with a short policy exchange, and must not get these lines in
    // it (MESH-ISSUE.48, #578 code review 5).
    {
        let engine = Arc::downgrade(engine);
        let hub = hub.member_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ANNOUNCE_AFTER).await;
            let Some(engine) = engine.upgrade() else {
                return;
            };
            if engine
                .mesh_link()
                .linked()
                .is_some_and(|(linked, _)| linked == hub)
            {
                engine.announce_held_joins();
            }
        });
    }
    let mut changed = engine.mesh_changes();
    let mut reported = (Vec::new(), Vec::new());
    // Hand on whichever policy is newer.
    let first = super::spread::greeting(engine, &hub_policy);
    if let Some(first) = first {
        write_json(&mut write, &first)
            .await
            .map_err(|e| unreachable(&e))?;
    }
    let expiry = tokio::time::sleep(until_expiry(hub.expires_at));
    tokio::pin!(expiry);
    let mut tick = tokio::time::interval(TICK);
    // The computer refused the link (ruling 13): no link, but its policy
    // exchange is still answered until it closes.
    let mut refused = false;
    loop {
        tokio::select! {
            line = lines.recv() => {
                let Some(line) = line else { break };
                let Ok(control) = serde_json::from_str::<Control>(line.trim()) else {
                    tracing::debug!(line = &*line, "an unknown control line from the hub");
                    continue;
                };
                if let Control::NotTheHub { .. } = control {
                    refused = true;
                    engine.mesh_link().down();
                    continue;
                }
                if let Some(answer) = member_handles(engine, control).await {
                    write_json(&mut write, &answer).await.map_err(|e| unreachable(&e))?;
                }
            }
            Some(control) = rx.recv() => {
                write_json(&mut write, &control).await.map_err(|e| unreachable(&e))?;
            }
            changed_ok = changed.changed() => {
                if changed_ok.is_err() {
                    break;
                }
                if link_target(engine) != target {
                    // A moved hub, or no hub (ruling a): whatever is queued,
                    // then the new policy itself, go to the old hub first, so
                    // it and every member linked to it learn of the move.
                    while let Ok(control) = rx.try_recv() {
                        let _ = write_json(&mut write, &control).await;
                    }
                    tell_the_old_hub(engine, &hub.member_id, &mut lines, &mut write).await;
                    break;
                }
                let ok = write_json(&mut write, &Control::PolicyAvailable { policy: engine.mesh_standing() }).await;
                ok.map_err(|e| unreachable(&e))?;
            }
            _ = tick.tick() => {
                let now = (own_addresses(engine), super::wake::own_targets());
                if now != reported {
                    let update = Control::PresenceUpdate {
                        addresses: now.0.clone(),
                        wake: now.1.clone(),
                    };
                    write_json(&mut write, &update).await.map_err(|e| unreachable(&e))?;
                    reported = now;
                }
                // Revoked, or out of the roster, since the link opened.
                if engine.admit_peer(&hub).is_err() {
                    break;
                }
            }
            // The hub's certificate expired (P4 gate): no link outlives it.
            () = &mut expiry => break,
            _ = mux.closed() => break,
        }
    }
    mux.close();
    if refused {
        return Err(PeerError::new(
            NOT_THE_HUB,
            format!("{} is not the hub in its policy", hub.member_id),
        ));
    }
    Ok(())
}

/// Hand the policy in force to `hub`, which it no longer names, before the
/// link to it closes: so it, and every member linked to it, learn of the move.
/// Then ask for the hub's: it handles lines in order, so once it sends the same
/// one, it has ours. Another one may have been on its way before, or be the
/// hub's side of a conflict: taken like any from a link.
async fn tell_the_old_hub(
    engine: &Arc<Engine>,
    hub: &str,
    lines: &mut mpsc::Receiver<Line>,
    write: &mut pu_transport::mux::MuxWriter,
) {
    let Some(envelope) = engine.mesh_envelope() else {
        return;
    };
    let tell = async {
        write_json(write, &Control::Policy { envelope })
            .await
            .ok()?;
        write_json(write, &Control::PolicyGet).await.ok()?;
        loop {
            let line = lines.recv().await?;
            let Ok(Control::Policy { envelope }) = serde_json::from_str(line.trim()) else {
                continue;
            };
            let theirs = envelope.standing().ok()?;
            super::spread::take(engine, envelope).await;
            engine.mesh_spread().note(hub, &theirs);
            if theirs == engine.mesh_standing() {
                return Some(());
            }
        }
    };
    let _ = tokio::time::timeout(HANDOVER_GRACE, tell).await;
}

/// This computer's bound edge addresses, as it reports them (at most
/// [`MAX_ADDRESSES`]).
fn own_addresses(engine: &Engine) -> Vec<String> {
    let mut addresses = engine.mesh_listening_addresses();
    addresses.sort();
    addresses.truncate(MAX_ADDRESSES);
    addresses
}

/// The hub's own presence entry, refreshed while members are linked, and
/// its wake targets in its own book: the hub is a wake relay and can be
/// woken like any member (C51, code review 5).
fn hub_self(engine: &Engine, links: &HubLinks) {
    let Ok(identity) = engine.mesh_identity() else {
        return;
    };
    let now = super::unix_now();
    let wake = super::wake::own_targets();
    engine
        .mesh_wake()
        .record(&identity.me.member_id, &wake, now);
    links.set_own(PresenceEntry {
        member_id: identity.me.member_id,
        online: true,
        addresses: own_addresses(engine),
        observed: None,
        last_seen: now,
        wake,
    });
}

/// A member's answer to one control line from the hub.
pub(crate) async fn member_handles(engine: &Arc<Engine>, control: Control) -> Option<Control> {
    match control {
        Control::Presence { members } => {
            for member in &members {
                engine
                    .mesh_wake()
                    .record(&member.member_id, &member.wake, member.last_seen);
            }
            engine.mesh_link().set_presence(members);
            None
        }
        Control::PolicyAvailable { policy } => {
            engine.mesh_link().heard(&policy);
            if let Some((hub, _)) = engine.mesh_link().linked() {
                engine.mesh_spread().note(&hub, &policy);
            }
            super::spread::reply(engine, &policy)
        }
        Control::PolicyGet => engine
            .mesh_envelope()
            .map(|envelope| Control::Policy { envelope }),
        Control::Policy { envelope } => super::spread::take_on_link(engine, envelope).await,
        Control::DialBack { splice, source } => {
            engine.dial_back(splice, source);
            None
        }
        Control::JoinPending {
            member_id,
            name,
            at,
            expires_at,
            needs_update,
            via: Some(via),
        } => {
            engine.join_announced(&member_id, &name, at, expires_at, &via, needs_update);
            None
        }
        Control::JoinPending { via: None, .. }
        | Control::HubHello { .. }
        | Control::PresenceUpdate { .. }
        | Control::DialBackRefused { .. }
        | Control::NotTheHub { .. } => None,
    }
}

// ---- A refusal (ruling 13) ----

/// What a refusal's policy exchange did, for the audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exchange {
    /// The member's newer policy, applied here (C19).
    Learned(Rank),
    /// The member's newer policy, refused by C19's checks.
    Refused,
    /// This computer's newer policy, sent to the member.
    Handed(Rank),
    /// Both held the same version.
    Same,
    /// No exchange: the member never finished the hello or the exchange
    /// within the deadline.
    None,
}

impl std::fmt::Display for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Learned(rank) => write!(f, "learned:{rank}"),
            Self::Refused => f.write_str("refused"),
            Self::Handed(rank) => write!(f, "handed:{rank}"),
            Self::Same => f.write_str("same"),
            Self::None => f.write_str("none"),
        }
    }
}

/// The control lines a refusal reads after the hello (ruling 13).
const REFUSAL_LINES: usize = 3;

/// Refuse a `pu-hub/2` link on a computer whose policy doesn't name it the
/// hub (ruling 13, MESH-ISSUE.48), after one policy exchange: the hello,
/// `not_the_hub`, then whichever side holds the newer policy hands it to
/// the other, checked by C19 like any policy from a link. So a new hub
/// that missed the old hub's handover learns the move from any member
/// linking to it, and an old hub hands its stale members the move.
///
/// The caller has admitted `cert` (C22 step 4) and found it in this
/// computer's roster (Q2). The whole exchange has [`HELLO_DEADLINE`]; at
/// most [`REFUSAL_LINES`] control lines are read after the hello, and one
/// policy is applied. Nothing else is taken: no presence, no address
/// (ruling 6). The session is never served as a link (Q1): the member
/// links again.
pub async fn refuse_with_policy<S>(engine: Arc<Engine>, tls: S, cert: MemberCert) -> Exchange
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let Ok(identity) = engine.mesh_identity() else {
        return Exchange::None;
    };
    let (read, write) = tokio::io::split(tls);
    let (accept, control) = super::only_channel("not the hub (C35)".into());
    let serve = mux::serve(read, write, accept, super::control_config());
    let exchange = tokio::time::timeout(
        HELLO_DEADLINE,
        refusal_control(&engine, &identity, control, &cert),
    );
    tokio::pin!(serve, exchange);
    tokio::select! {
        done = &mut exchange => done.unwrap_or(Exchange::None),
        // The session ended (the member closes once it has applied a
        // policy handed to it): the exchange sees its stream end, so let
        // it say what it did.
        _ = &mut serve => exchange.await.unwrap_or(Exchange::None),
    }
}

async fn refusal_control(
    engine: &Arc<Engine>,
    identity: &super::Identity,
    control: impl Future<Output = Option<MuxStream>>,
    cert: &MemberCert,
) -> Exchange {
    let Some(control) = control.await else {
        return Exchange::None;
    };
    // An admitted member's: its policy may be longer than a window.
    control.reader.prove();
    let mut write = control.writer;
    let mut lines = control_lines(BufReader::new(control.reader));
    let Some(line) = lines.recv().await else {
        return Exchange::None;
    };
    let ours = Control::hello(identity);
    let Ok(theirs) = serde_json::from_str::<Control>(line.trim()) else {
        return Exchange::None;
    };
    let Ok(theirs) = agree(&ours, &theirs, cert) else {
        return Exchange::None;
    };
    let member_rank = theirs.rank;
    let mine = engine.mesh_policy_rank();
    let said = async {
        write_json(&mut write, &ours).await?;
        write_json(&mut write, &Control::NotTheHub { policy: mine }).await?;
        if member_rank > mine {
            write_json(&mut write, &Control::PolicyGet).await?;
        } else if member_rank < mine {
            let policy = engine.mesh_standing();
            write_json(&mut write, &Control::PolicyAvailable { policy }).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    if said.await.is_err() {
        return Exchange::None;
    }
    if member_rank == mine {
        return Exchange::Same;
    }
    // At most three lines after the hello: a member links as usual, so it
    // announces its own version and may report its presence (its first
    // tick) before it answers.
    // A held join's `join_pending` doesn't count (at most one per join a
    // member may hold), so it never crowds out the member's answer.
    let mut budget = REFUSAL_LINES;
    let mut joins = 0;
    while budget > 0 {
        let Some(line) = lines.recv().await else {
            return Exchange::None;
        };
        let Ok(control) = serde_json::from_str::<Control>(line.trim()) else {
            budget -= 1;
            continue;
        };
        if matches!(control, Control::JoinPending { .. })
            && joins < pu_core::mesh::store::PENDING_MAX
        {
            joins += 1;
            continue;
        }
        budget -= 1;
        match control {
            Control::Policy { envelope } if member_rank > mine => {
                return match super::spread::take(engine, envelope).await {
                    super::spread::Learned::Applied => Exchange::Learned(engine.mesh_policy_rank()),
                    _ => Exchange::Refused,
                };
            }
            Control::PolicyGet if member_rank < mine => {
                let Some(envelope) = engine.mesh_envelope() else {
                    return Exchange::None;
                };
                if write_json(&mut write, &Control::Policy { envelope })
                    .await
                    .is_err()
                {
                    return Exchange::None;
                }
                let _ = tokio::io::AsyncWriteExt::flush(&mut write).await;
                // Let the member read it before the session closes: it
                // closes its end once it has applied the move.
                let drained = async { while lines.recv().await.is_some() {} };
                let _ = tokio::time::timeout(Duration::from_secs(1), drained).await;
                return Exchange::Handed(mine);
            }
            _ => {}
        }
    }
    Exchange::None
}

// ---- The hub's side ----

/// One member's link, as the hub holds it.
struct HubLink {
    generation: u64,
    sender: mpsc::Sender<Control>,
    key: SpliceKey,
    last_seen: i64,
    addresses: Vec<String>,
    wake: Vec<pu_core::mesh::wake::WakeTarget>,
    observed: String,
    close: tokio::sync::watch::Sender<bool>,
}

/// The hub's links, one per member (C35, C36, C37).
#[derive(Default)]
pub struct HubLinks {
    links: std::sync::Mutex<std::collections::HashMap<String, HubLink>>,
    generation: std::sync::atomic::AtomicU64,
    /// The hub's own entry: online, its addresses and where to wake it, so
    /// members see it as a wake relay (C51, code review 5).
    own: std::sync::Mutex<Option<PresenceEntry>>,
}

/// At most this many members are linked at once (C37).
pub const MAX_LINKS: usize = 256;

impl HubLinks {
    fn lock(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, HubLink>> {
        self.links.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Everyone linked now, for presence.
    pub fn presence(&self) -> Vec<PresenceEntry> {
        let mut members: Vec<PresenceEntry> = self
            .lock()
            .iter()
            .map(|(member_id, link)| PresenceEntry {
                member_id: member_id.clone(),
                online: true,
                addresses: link.addresses.clone(),
                observed: Some(link.observed.clone()),
                last_seen: link.last_seen,
                wake: link.wake.clone(),
            })
            .collect();
        if let Some(own) = self.own.lock().unwrap_or_else(|e| e.into_inner()).clone()
            && !members.iter().any(|m| m.member_id == own.member_id)
        {
            members.push(own);
        }
        members.sort_by(|a, b| a.member_id.cmp(&b.member_id));
        members
    }

    /// Set the hub's own entry, telling every member when it changed (its
    /// `last_seen` alone is no change).
    fn set_own(&self, entry: PresenceEntry) {
        let changed = {
            let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
            let same = own.as_ref().is_some_and(|old| {
                old.member_id == entry.member_id
                    && old.addresses == entry.addresses
                    && old.wake == entry.wake
            });
            *own = Some(entry);
            !same
        };
        if changed {
            self.broadcast_presence();
        }
    }

    /// The sender and generation of `member_id`'s link, for a splice. The
    /// key stays here: the splice reaches it only through [`Self::key_of`]
    /// for the preamble check (ruling 9).
    pub fn dial_back_to(&self, member_id: &str) -> Option<(mpsc::Sender<Control>, u64)> {
        let links = self.lock();
        let link = links.get(member_id)?;
        Some((link.sender.clone(), link.generation))
    }

    /// The key of `member_id`'s link of `generation`, if it is still up.
    pub fn key_of(&self, member_id: &str, generation: u64) -> Option<SpliceKey> {
        let links = self.lock();
        let link = links.get(member_id)?;
        (link.generation == generation).then_some(link.key)
    }

    /// Whether `member_id` has a live link.
    pub fn is_linked(&self, member_id: &str) -> bool {
        self.lock().contains_key(member_id)
    }

    /// Close `member_id`'s link (revocation).
    pub fn close_member(&self, member_id: &str) {
        if let Some(link) = self.lock().remove(member_id) {
            link.close.send_replace(true);
        }
        self.broadcast_presence();
    }

    /// Close every link (hub off, leave).
    pub fn close_all(&self) {
        *self.own.lock().unwrap_or_else(|e| e.into_inner()) = None;
        for (_, link) in self.lock().drain() {
            link.close.send_replace(true);
        }
    }

    /// Tell the linked members among `members` `control`.
    pub fn send_to(&self, members: &[&str], control: &Control) {
        for (member_id, link) in self.lock().iter() {
            if members.contains(&member_id.as_str()) {
                let _ = link.sender.try_send(control.clone());
            }
        }
    }

    /// Tell every linked member `control`.
    pub fn broadcast(&self, control: &Control) {
        for link in self.lock().values() {
            let _ = link.sender.try_send(control.clone());
        }
    }

    fn broadcast_presence(&self) {
        self.broadcast(&Control::Presence {
            members: self.presence(),
        });
    }

    fn admit(
        &self,
        member_id: &str,
        key: SpliceKey,
        sender: mpsc::Sender<Control>,
        observed: String,
    ) -> Result<(u64, tokio::sync::watch::Receiver<bool>), PeerError> {
        let generation = self
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let (close, closed) = tokio::sync::watch::channel(false);
        let mut links = self.lock();
        if !links.contains_key(member_id) && links.len() >= MAX_LINKS {
            return Err(PeerError::new(
                crate::engine_state::codes::PEER_BUSY,
                format!("the hub holds {MAX_LINKS} links"),
            ));
        }
        let now = super::unix_now();
        // The newest link from a member wins (C35).
        if let Some(older) = links.insert(
            member_id.to_string(),
            HubLink {
                generation,
                sender,
                key,
                last_seen: now,
                addresses: Vec::new(),
                wake: Vec::new(),
                observed,
                close,
            },
        ) {
            older.close.send_replace(true);
        }
        Ok((generation, closed))
    }

    fn update(
        &self,
        member_id: &str,
        generation: u64,
        addresses: Vec<String>,
        wake: Vec<pu_core::mesh::wake::WakeTarget>,
    ) {
        if let Some(link) = self.lock().get_mut(member_id)
            && link.generation == generation
        {
            link.addresses = addresses;
            link.wake = wake;
            link.last_seen = super::unix_now();
        }
        self.broadcast_presence();
    }

    fn remove(&self, member_id: &str, generation: u64) {
        let mut links = self.lock();
        if links
            .get(member_id)
            .is_some_and(|link| link.generation == generation)
        {
            links.remove(member_id);
        }
        drop(links);
        self.broadcast_presence();
    }
}

/// Only addresses a member may dial (C36 Rev 2.7 rulings 6, b): the LANP
/// rule on this side, never loopback (so a hub can't aim a member at its
/// own services), on the mesh port `mesh_port` (any port only when it is
/// 0, an ephemeral test listener), at most [`MAX_ADDRESSES`].
pub fn dialable(addresses: &[String], mesh_port: u16) -> Vec<SocketAddr> {
    addresses
        .iter()
        .filter_map(|address| address.parse::<SocketAddr>().ok())
        .filter(|address| pu_core::mesh::address::bindable(address.ip()))
        .filter(|address| !address.ip().is_loopback())
        .filter(|address| mesh_port == 0 || address.port() == mesh_port)
        .take(MAX_ADDRESSES)
        .collect()
}

/// Serve one member's link on the hub, on an accepted TLS session whose
/// ALPN is `pu-hub/2` and whose peer is admitted.
pub async fn serve_hub<S>(
    engine: Arc<Engine>,
    tls: S,
    key: SpliceKey,
    cert: MemberCert,
    address: SocketAddr,
) where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let Ok(identity) = engine.mesh_identity() else {
        return;
    };
    let (read, write) = tokio::io::split(tls);
    let (accept, control) = super::only_channel("a link carries control only (C35)".into());
    let serve = mux::serve(read, write, accept, super::control_config());
    let control = serve_hub_control(
        engine.clone(),
        identity,
        control,
        key,
        cert.clone(),
        address,
    );
    tokio::select! {
        _ = serve => {}
        () = control => {}
    }
    tracing::debug!(member = %cert.member_id, "a member's link ended");
}

async fn serve_hub_control(
    engine: Arc<Engine>,
    identity: super::Identity,
    control: impl Future<Output = Option<MuxStream>>,
    key: SpliceKey,
    cert: MemberCert,
    address: SocketAddr,
) {
    let Ok(Some(control)) = tokio::time::timeout(HELLO_DEADLINE, control).await else {
        return;
    };
    // An admitted member's: its lines may be longer than a window.
    control.reader.prove();
    let mut write = control.writer;
    let mut lines = control_lines(BufReader::new(control.reader));
    let Ok(Some(line)) = tokio::time::timeout(HELLO_DEADLINE, lines.recv()).await else {
        return;
    };
    let ours = Control::hello(&identity);
    let Ok(theirs) = serde_json::from_str::<Control>(line.trim()) else {
        return;
    };
    let member_policy = match agree(&ours, &theirs, &cert) {
        Ok(policy) => policy,
        Err(_) => return,
    };
    if write_json(&mut write, &ours).await.is_err() {
        return;
    }
    let (tx, mut rx) = mpsc::channel::<Control>(64);
    let links = engine.mesh_hub_links();
    let Ok((generation, mut closed)) = links.admit(&cert.member_id, key, tx, address.to_string())
    else {
        return;
    };
    hub_self(&engine, links);
    let member = cert.member_id.clone();
    engine.mesh_audit(format!(
        "session=- event=link peer={} address={} alpn=pu-hub/2 outcome=ok",
        pu_core::audit::field(&member),
        pu_core::audit::field(&address.to_string()),
    ));
    engine.mesh_spread().note(&member, &member_policy);
    let first = super::spread::greeting(&engine, &member_policy);
    let mut ok = true;
    if let Some(first) = first {
        ok = write_json(&mut write, &first).await.is_ok();
    }
    ok = ok
        && write_json(
            &mut write,
            &Control::Presence {
                members: links.presence(),
            },
        )
        .await
        .is_ok();
    let mut changed = engine.mesh_changes();
    let mut tick = tokio::time::interval(TICK);
    let expiry = tokio::time::sleep(until_expiry(cert.expires_at));
    tokio::pin!(expiry);
    while ok {
        tokio::select! {
            line = lines.recv() => {
                let Some(line) = line else { break };
                let Ok(control) = serde_json::from_str::<Control>(line.trim()) else { continue };
                let answer = match control {
                    Control::PresenceUpdate { addresses, wake } => {
                        let mut addresses = addresses;
                        addresses.truncate(MAX_ADDRESSES);
                        let wake = pu_core::mesh::wake::clean(&wake);
                        engine.mesh_wake().record(&member, &wake, super::unix_now());
                        links.update(&member, generation, addresses, wake);
                        None
                    }
                    Control::PolicyGet => engine.mesh_envelope().map(|envelope| Control::Policy { envelope }),
                    Control::PolicyAvailable { policy } => {
                        engine.mesh_spread().note(&member, &policy);
                        super::spread::reply(&engine, &policy)
                    }
                    Control::Policy { envelope } => super::spread::take_on_link(&engine, envelope).await,
                    Control::DialBackRefused { splice, code } => {
                        engine.splice_refused(&splice, &code);
                        None
                    }
                    // A join this member holds (ruling 23): to every linked
                    // admin, and to the hub itself when it is one. The
                    // holder is the link's member, never the line's word.
                    Control::JoinPending { member_id, name, at, expires_at, needs_update, .. } => {
                        let relayed = Control::JoinPending {
                            member_id: member_id.clone(),
                            name: name.clone(),
                            at,
                            expires_at,
                            needs_update,
                            via: Some(member.clone()),
                        };
                        if let Some(policy) = engine.mesh_policy() {
                            let admins: Vec<&str> = policy
                                .members
                                .iter()
                                .filter(|m| m.admin && m.id != member)
                                .map(|m| m.id.as_str())
                                .collect();
                            links.send_to(&admins, &relayed);
                        }
                        engine.join_announced(&member_id, &name, at, expires_at, &member, needs_update);
                        None
                    }
                    _ => None,
                };
                if let Some(answer) = answer {
                    ok = write_json(&mut write, &answer).await.is_ok();
                }
            }
            Some(control) = rx.recv() => {
                ok = write_json(&mut write, &control).await.is_ok();
            }
            changed_ok = changed.changed() => {
                if changed_ok.is_err() {
                    break;
                }
                let policy = engine.mesh_standing();
                ok = write_json(&mut write, &Control::PolicyAvailable { policy }).await.is_ok();
            }
            _ = closed.changed() => break,
            // The member's certificate expired (P4 gate).
            () = &mut expiry => break,
            _ = tick.tick() => {
                if engine.admit_peer(&cert).is_err() {
                    break;
                }
                hub_self(&engine, links);
            }
        }
    }
    links.remove(&member, generation);
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "link_refusal_tests.rs"]
mod refusal_tests;
