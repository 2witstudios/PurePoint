//! Outbound routes (C22, C23 Rev 2.5): one session per member, reused for
//! every request to it, dialled by racing its candidate addresses.
//!
//! - Candidates are tried in order, at most 3 at once, each 250 ms after
//!   the one before. The first to finish TLS with the expected member wins;
//!   one that answers as another member is skipped (`PEER_IDENTITY`).
//! - The winner is then checked against the policy in force (a revoked
//!   server gets no session) and runs the hello.
//! - A second request for a member while its dial is pending waits for it.
//! - A session with no request channel open for 10 minutes is closed.
//! - P4 (C38 Rev 2.7): the hub route is a candidate too. It starts
//!   [`DialLimits::hub_delay`] after the first direct one (at once when
//!   there is none), so a direct path gets the first chance; every route
//!   ends in the same end-to-end handshake with the expected member. A
//!   session on the hub route is replaced by a direct one when a direct
//!   candidate answers later (tried at most once a minute); open channels
//!   stay where they are.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pu_core::mesh::root::MemberCert;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::Identity;
use super::edge::{client_config, system_clock};
use super::peer::{Hello, Outbound, PeerError};
use super::sessions::{Caps, Direction, RouteKind};
use crate::engine::Engine;
use crate::engine_state::codes::{
    CERT_EXPIRED, NOT_IN_ROSTER, PEER_IDENTITY, PEER_UNREACHABLE, PEER_VERSION, REVOKED,
};
use pu_core::protocol::TriedRoute;

/// How long "it doesn't know this machine yet" answers for a member without
/// dialling it again. Each refusal counts towards the sessions a minute it
/// takes from one address (C25: 20). Dialling for every call would pass that
/// soon after a join, and it would then cut the connection without a word:
/// `unreachable`, where the reason is known.
/// A session it opens here ends this early ([`Routes::lists_us`]).
const UNLISTED_HOLD: Duration = Duration::from_secs(5);

/// How a dial is bounded (C22, C23).
#[derive(Debug, Clone, Copy)]
pub struct DialLimits {
    /// TCP connect plus TLS, per candidate (5 s).
    pub handshake: Duration,
    /// For the server's hello (5 s).
    pub hello: Duration,
    /// Candidates dialled at once (3).
    pub race: usize,
    /// Between starting one candidate and the next (250 ms).
    pub stagger: Duration,
    /// A session with no request open this long is closed (10 min).
    pub idle: Duration,
    /// The hub route starts this long after the first direct candidate
    /// (C38 Rev 2.7 ruling 5: 750 ms).
    pub hub_delay: Duration,
    /// How often a session on the hub route tries a direct one (60 s).
    pub upgrade_every: Duration,
}

/// Where a member may be reached (C38): its direct addresses, in order, and
/// the hub's addresses, for a spliced session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Candidates {
    pub direct: Vec<SocketAddr>,
    pub hub: Vec<SocketAddr>,
}

impl From<&[SocketAddr]> for Candidates {
    fn from(direct: &[SocketAddr]) -> Self {
        Self {
            direct: direct.to_vec(),
            ..Self::default()
        }
    }
}

impl<const N: usize> From<&[SocketAddr; N]> for Candidates {
    fn from(direct: &[SocketAddr; N]) -> Self {
        Self::from(&direct[..])
    }
}

impl Candidates {
    pub fn is_empty(&self) -> bool {
        self.direct.is_empty() && self.hub.is_empty()
    }
}

impl Default for DialLimits {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(5),
            hello: Duration::from_secs(5),
            race: 3,
            stagger: Duration::from_millis(250),
            idle: Duration::from_secs(10 * 60),
            hub_delay: Duration::from_millis(750),
            upgrade_every: Duration::from_secs(60),
        }
    }
}

/// One established TLS connection to the expected member.
struct Reached {
    tls: TlsStream<TcpStream>,
    cert: MemberCert,
    address: String,
}

/// Dial one candidate: TCP, then TLS expecting `member_id`.
async fn attempt(
    identity: Identity,
    member_id: String,
    target: SocketAddr,
    limits: DialLimits,
) -> Result<Reached, PeerError> {
    let address = target.to_string();
    let deadline = limits.handshake;
    let connect = async {
        let tcp = TcpStream::connect(target)
            .await
            .map_err(|e| PeerError::new(PEER_UNREACHABLE, format!("{address}: {e}")))?;
        let _ = tcp.set_nodelay(true);
        let config = client_config(&identity.trust, &identity.me, &member_id, system_clock())
            .map_err(|e| PeerError::new(PEER_UNREACHABLE, e.to_string()))?;
        let name = ServerName::try_from(super::server_name(&member_id))
            .map_err(|e| PeerError::new(PEER_IDENTITY, e.to_string()))?;
        TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|e| classify(&address, &e))
    };
    let tls = tokio::time::timeout(deadline, connect)
        .await
        .map_err(|_| {
            PeerError::new(
                PEER_UNREACHABLE,
                format!("{address}: no handshake within {deadline:?}"),
            )
        })??;
    let cert = super::verify::peer_member(
        &identity.trust,
        tls.get_ref().1.peer_certificates(),
        super::unix_now(),
    )
    .map_err(|e| PeerError::new(PEER_IDENTITY, format!("{address}: {e}")))?;
    // Nothing falls back to a default protocol (C21), and `pu-peer/2` is
    // between computers only.
    if tls.get_ref().1.alpn_protocol() != Some(super::ALPN_PEER) {
        return Err(PeerError::new(
            PEER_VERSION,
            format!("{address}: the server did not select pu-peer/2"),
        ));
    }
    if cert.kind != pu_core::mesh::root::MemberKind::Computer {
        return Err(PeerError::new(
            PEER_IDENTITY,
            format!("{address}: the server is not a machine"),
        ));
    }
    Ok(Reached { tls, cert, address })
}

/// The `Error` code a failed handshake is reported with.
pub(crate) fn classify(address: &str, error: &std::io::Error) -> PeerError {
    let tls = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>());
    let code = match tls {
        Some(rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForName)) => {
            PEER_IDENTITY
        }
        Some(rustls::Error::General(message)) if message.contains("expired") => CERT_EXPIRED,
        Some(rustls::Error::General(message)) if message.contains("server name") => PEER_IDENTITY,
        // A mesh server refuses an SNI for another member. rustls answers a
        // declined certificate with access_denied (C21 names
        // unrecognized_name; rustls cannot send that one).
        Some(rustls::Error::AlertReceived(rustls::AlertDescription::AccessDenied)) => PEER_IDENTITY,
        // It doesn't know this protocol: a PurePoint before v0.18.
        Some(rustls::Error::AlertReceived(rustls::AlertDescription::NoApplicationProtocol)) => {
            let message =
                format!("{address}: it runs an older PurePoint; update PurePoint on that machine");
            return PeerError {
                unproven: true,
                ..PeerError::new(PEER_VERSION, message)
            };
        }
        _ => PEER_UNREACHABLE,
    };
    PeerError::new(code, format!("{address}: {error}"))
}

/// Why a failed candidate was skipped, as `MeshMemberState.tried` says it
/// (C44).
pub(crate) fn skip_reason(error: &PeerError) -> &'static str {
    use crate::engine_state::codes::NOT_IN_MESH;
    match error.code.as_str() {
        PEER_IDENTITY => "identity",
        REVOKED | NOT_IN_MESH | CERT_EXPIRED | "not_granted" => "rule",
        PEER_VERSION => "version",
        _ if error.message.contains(" within ") => "timeout",
        _ => "unreachable",
    }
}

/// The error a dial reports when every candidate failed: the most telling
/// one (an identity, removal or expiry beats an unreachable address).
fn most_telling(errors: Vec<PeerError>, hub_tried: bool) -> PeerError {
    let rank = |error: &PeerError| match error.code.as_str() {
        PEER_IDENTITY | NOT_IN_ROSTER | REVOKED => 0,
        CERT_EXPIRED => 1,
        PEER_VERSION if !error.unproven => 2,
        PEER_VERSION => 3,
        _ => 4,
    };
    let hub_down = hub_tried
        && errors
            .iter()
            .any(|e| e.code == PEER_UNREACHABLE && e.message.starts_with("hub route:"));
    let mut error = errors
        .into_iter()
        .min_by_key(rank)
        .unwrap_or_else(|| PeerError::new(PEER_UNREACHABLE, "no address is known for this member"));
    // Ruling 8: one code for a call that found no route; the detail says
    // the hub route was down too.
    if hub_down && error.code == PEER_UNREACHABLE && !error.message.starts_with("hub route:") {
        error.message = format!("{}; the hub route was down", error.message);
    }
    error
}

/// One candidate all the way to a working session (MESH-ISSUE.40): TCP,
/// TLS with the expected member, the policy check, registration and the
/// C22 hello. Only a session whose hello has passed can win the race, so
/// a route that stalls in its hello never costs a call another candidate
/// could have served.
async fn open_session(
    engine: Arc<Engine>,
    identity: Identity,
    member_id: String,
    target: SocketAddr,
    route: RouteKind,
    ticket: super::sessions::Ticket,
    limits: DialLimits,
) -> Result<(Outbound, RouteKind), PeerError> {
    let label = |error: PeerError| match route {
        RouteKind::Hub => PeerError {
            message: format!("hub route: {}", error.message),
            ..error
        },
        RouteKind::Direct => error,
    };
    let reached = attempt(identity.clone(), member_id.clone(), target, limits)
        .await
        .map_err(label)?;
    // The client runs the server checks too: a revoked server, another mesh's
    // certificate, or a revoked certificate gets no session. A revocation or
    // leave that lands before or after this check still wins at registration.
    engine.admit_peer(&reached.cert).map_err(refusal)?;
    let guard = engine
        .mesh_sessions()
        .register(
            &member_id,
            Direction::Outbound,
            &reached.address,
            super::unix_now(),
            Caps::default(),
            ticket,
        )
        .map_err(|full| match full {
            super::sessions::Full::Closed { code } => {
                PeerError::new(&code, "the session was closed before it opened")
            }
            _ => PeerError::new(PEER_UNREACHABLE, "the session could not register"),
        })?;
    engine.mesh_sessions().set_route(guard.id, route);
    let budget = engine.mesh_budget().member(&member_id);
    Outbound::start(
        Arc::downgrade(&engine),
        reached.tls,
        reached.cert,
        Hello::ours(&identity),
        guard,
        limits.hello,
        budget,
    )
    .await
    .map(|session| (session, route))
    .map_err(label)
}

/// Race `candidates` for `member_id` (C23, C38): the first to complete the
/// handshake *and* the hello with the expected member wins; the others are
/// dropped, closing their sessions. Direct candidates go `race` at a time,
/// `stagger` apart; hub candidates one at a time, from `hub_delay` after
/// the first direct start (at once with none), outside the direct cap so
/// a hung direct address never holds the hub route back.
async fn race(
    engine: &Arc<Engine>,
    identity: &Identity,
    member_id: &str,
    candidates: &Candidates,
    ticket: super::sessions::Ticket,
    limits: DialLimits,
    tried: &mut Vec<TriedRoute>,
) -> Result<(Outbound, RouteKind), PeerError> {
    let started = Instant::now();
    let hub_from = if candidates.direct.is_empty() {
        Duration::ZERO
    } else {
        limits.hub_delay
    };
    let mut running = JoinSet::new();
    let (mut next, mut next_hub) = (0, 0);
    let mut hub_running = 0usize;
    let mut errors = Vec::new();
    let mut started_last: Option<Instant> = None;
    // The whole path is bounded per candidate: handshake plus hello.
    let open = |target: SocketAddr, route: RouteKind| {
        let label = target.to_string();
        let task = open_session(
            engine.clone(),
            identity.clone(),
            member_id.to_string(),
            target,
            route,
            ticket,
            limits,
        );
        async move { (label, route, task.await) }
    };
    loop {
        let direct_running = running.len() - hub_running;
        let can_start = next < candidates.direct.len() && direct_running < limits.race.max(1);
        let wait = match (can_start, started_last) {
            (false, _) => None,
            (true, None) => Some(Duration::ZERO),
            (true, Some(last)) => Some(limits.stagger.saturating_sub(last.elapsed())),
        };
        let hub_wait = (next_hub < candidates.hub.len() && hub_running == 0)
            .then(|| hub_from.saturating_sub(started.elapsed()));
        if running.is_empty() && wait.is_none() && hub_wait.is_none() {
            return Err(most_telling(errors, !candidates.hub.is_empty()));
        }
        tokio::select! {
            () = tokio::time::sleep(wait.unwrap_or(Duration::ZERO)), if wait.is_some() => {
                running.spawn(open(candidates.direct[next], RouteKind::Direct));
                next += 1;
                started_last = Some(Instant::now());
            }
            () = tokio::time::sleep(hub_wait.unwrap_or(Duration::ZERO)), if hub_wait.is_some() => {
                running.spawn(open(candidates.hub[next_hub], RouteKind::Hub));
                next_hub += 1;
                hub_running += 1;
            }
            Some(done) = running.join_next(), if !running.is_empty() => match done {
                Ok((_, _, Ok(won))) => return Ok(won),
                Ok((candidate, route, Err(error))) => {
                    if route == RouteKind::Hub {
                        hub_running = hub_running.saturating_sub(1);
                    }
                    tracing::debug!(member_id, %error, "a mesh candidate failed");
                    tried.push(TriedRoute {
                        candidate,
                        skipped: skip_reason(&error).into(),
                        route: Some(route.to_string()),
                    });
                    errors.push(error);
                }
                Err(error) => errors.push(PeerError::new(PEER_UNREACHABLE, error.to_string())),
            },
        }
    }
}

/// An outbound session and how much it is used.
pub struct Route {
    pub session: Outbound,
    /// Direct, or spliced by the hub (C38).
    pub kind: RouteKind,
    open: AtomicUsize,
    idle_since: std::sync::Mutex<Instant>,
    /// When a direct dial last tried to replace this hub route.
    upgrade_tried: std::sync::Mutex<Option<Instant>>,
}

impl Route {
    /// Open one request channel; the returned guard counts it as in use.
    pub async fn open(
        self: &Arc<Self>,
    ) -> Result<
        (
            pu_transport::mux::MuxReader,
            pu_transport::mux::MuxWriter,
            InUse,
        ),
        PeerError,
    > {
        self.open.fetch_add(1, Ordering::AcqRel);
        let in_use = InUse(self.clone());
        let (read, write) = self.session.open().await?;
        Ok((read, write, in_use))
    }

    fn idle_for(&self) -> Option<Duration> {
        (self.open.load(Ordering::Acquire) == 0).then(|| {
            self.idle_since
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .elapsed()
        })
    }
}

/// A request channel in use on a route.
pub struct InUse(Arc<Route>);

impl Drop for InUse {
    fn drop(&mut self) {
        if self.0.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            *self.0.idle_since.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }
    }
}

/// The outbound sessions, one per member.
#[derive(Default)]
pub struct Routes {
    routes: std::sync::Mutex<HashMap<String, Arc<Route>>>,
    /// The candidates each member's last dial tried and skipped (C44).
    tried: std::sync::Mutex<HashMap<String, Vec<TriedRoute>>>,
    dialling: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The members that don't list this machine yet, when each last said so
    /// and its answer ([`UNLISTED_HOLD`]).
    unlisted: std::sync::Mutex<HashMap<String, (Instant, PeerError)>>,
    reaper: std::sync::OnceLock<()>,
}

impl Routes {
    /// The session to `member_id`, dialled over `candidates` if there is
    /// none open.
    pub async fn route(
        &self,
        engine: &Arc<Engine>,
        member_id: &str,
        candidates: impl Into<Candidates>,
        limits: DialLimits,
    ) -> Result<Arc<Route>, PeerError> {
        let candidates: Candidates = candidates.into();
        self.start_reaper(engine, limits.idle);
        let gate = self.gate(member_id);
        let _dialling = gate.lock().await;
        if let Some(route) = self.open_route(member_id) {
            // A route is reused only while its member is still admitted
            // (review #4): a revocation, or a leave, closes it here too.
            if let Err(refused) = engine.admit_peer(&route.session.peer) {
                route.session.close();
                self.routes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(member_id);
                return Err(refusal(refused));
            }
            self.maybe_upgrade(engine, member_id, &route, &candidates, limits);
            return Ok(route);
        }
        if let Some(refused) = self.unlisted(member_id) {
            return Err(refused);
        }
        let mut tried = Vec::new();
        let dialled = dial_recorded(engine, member_id, &candidates, limits, &mut tried).await;
        if let Err(error) = &dialled
            && error.code == NOT_IN_ROSTER
        {
            self.unlisted
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(member_id.to_string(), (Instant::now(), error.clone()));
        }
        self.tried
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(member_id.to_string(), tried);
        let (session, kind) = dialled?;
        let route = Arc::new(Route {
            session,
            kind,
            open: AtomicUsize::new(0),
            idle_since: std::sync::Mutex::new(Instant::now()),
            upgrade_tried: std::sync::Mutex::new(Some(Instant::now())),
        });
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(member_id.to_string(), route.clone());
        Ok(route)
    }

    /// `member_id` lists this machine now: it opened a session here, which it
    /// does only with a machine its own policy lists. The next call dials it.
    /// This lets nothing in: a dial still checks both policies.
    pub(super) fn lists_us(&self, member_id: &str) {
        self.unlisted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(member_id);
    }

    /// `member_id`'s answer that it doesn't list this machine, while it is
    /// held.
    fn unlisted(&self, member_id: &str) -> Option<PeerError> {
        let mut unlisted = self.unlisted.lock().unwrap_or_else(|e| e.into_inner());
        unlisted.retain(|_, (at, _)| at.elapsed() < UNLISTED_HOLD);
        unlisted.get(member_id).map(|(_, error)| error.clone())
    }

    /// The candidates `member_id`'s last dial tried and skipped (C44);
    /// `None` before any dial.
    pub fn tried(&self, member_id: &str) -> Option<Vec<TriedRoute>> {
        self.tried
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(member_id)
            .cloned()
    }

    /// A session on the hub route tries a direct one in the background,
    /// at most once a minute; on success new requests use it, and the hub
    /// session idles out (C38).
    fn maybe_upgrade(
        &self,
        engine: &Arc<Engine>,
        member_id: &str,
        route: &Arc<Route>,
        candidates: &Candidates,
        limits: DialLimits,
    ) {
        if route.kind == RouteKind::Direct || candidates.direct.is_empty() {
            return;
        }
        {
            let mut tried = route
                .upgrade_tried
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if tried.is_some_and(|at| at.elapsed() < limits.upgrade_every) {
                return;
            }
            *tried = Some(Instant::now());
        }
        let engine = engine.clone();
        let member_id = member_id.to_string();
        let hub_route = route.clone();
        let direct = Candidates {
            direct: candidates.direct.clone(),
            ..Candidates::default()
        };
        tokio::spawn(async move {
            let Ok((session, kind)) = dial_kind(&engine, &member_id, &direct, limits).await else {
                return;
            };
            let routes = engine.mesh_routes();
            // Under the dialling gate (P4 gate, arch 10): the direct route
            // replaces only the hub route it was dialled for, so a route
            // dialled meanwhile, or a leave's close_all, is never undone.
            let gate = routes.gate(&member_id);
            let _dialling = gate.lock().await;
            let mut map = routes.routes.lock().unwrap_or_else(|e| e.into_inner());
            match map.get(&member_id) {
                Some(current) if Arc::ptr_eq(current, &hub_route) => {
                    tracing::info!(member_id, from = %hub_route.kind, "a direct route replaced the route");
                    map.insert(
                        member_id,
                        Arc::new(Route {
                            session,
                            kind,
                            open: AtomicUsize::new(0),
                            idle_since: std::sync::Mutex::new(Instant::now()),
                            upgrade_tried: std::sync::Mutex::new(None),
                        }),
                    );
                }
                _ => session.close(),
            }
        });
    }

    fn gate(&self, member_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.dialling
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(member_id.to_string())
            .or_default()
            .clone()
    }

    /// The open route to `member_id` that a call can take without
    /// resolving any candidate (P4 gate ruling f, MESH-ISSUE.40): a direct
    /// one, or a hub one whose next try at a direct route isn't due yet.
    pub fn open_settled(&self, member_id: &str, limits: DialLimits) -> Option<Arc<Route>> {
        self.open_route(member_id).filter(|route| {
            route.kind == RouteKind::Direct
                || route
                    .upgrade_tried
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some_and(|at| at.elapsed() < limits.upgrade_every)
        })
    }

    fn open_route(&self, member_id: &str) -> Option<Arc<Route>> {
        let mut routes = self.routes.lock().unwrap_or_else(|e| e.into_inner());
        match routes.get(member_id) {
            Some(route) if !route.session.is_closed() => Some(route.clone()),
            Some(_) => {
                routes.remove(member_id);
                None
            }
            None => None,
        }
    }

    /// Close every route (`pu mesh leave`).
    pub fn close_all(&self) {
        self.unlisted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        for (_, route) in self
            .routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
        {
            route.session.close();
        }
    }

    fn start_reaper(&self, engine: &Arc<Engine>, idle: Duration) {
        if self.reaper.set(()).is_err() {
            return;
        }
        let engine = Arc::downgrade(engine);
        tokio::spawn(async move {
            let tick = (idle / 10).clamp(Duration::from_millis(10), Duration::from_secs(30));
            loop {
                tokio::time::sleep(tick).await;
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                engine.mesh_routes().reap(idle);
            }
        });
    }

    /// Close routes idle for `idle` with no request open (C24).
    fn reap(&self, idle: Duration) {
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|member_id, route| {
                let keep =
                    !route.session.is_closed() && route.idle_for().is_none_or(|for_| for_ < idle);
                if !keep {
                    tracing::debug!(member_id, "closing an idle mesh route");
                    route.session.close();
                }
                keep
            });
    }
}

/// Dial `member_id` and open a session (C22 client side).
pub async fn dial(
    engine: &Arc<Engine>,
    member_id: &str,
    candidates: &[SocketAddr],
    limits: DialLimits,
) -> Result<Outbound, PeerError> {
    dial_kind(engine, member_id, &Candidates::from(candidates), limits)
        .await
        .map(|(session, _)| session)
}

/// [`dial`] over direct and hub candidates (C38), saying which won.
pub async fn dial_kind(
    engine: &Arc<Engine>,
    member_id: &str,
    candidates: &Candidates,
    limits: DialLimits,
) -> Result<(Outbound, RouteKind), PeerError> {
    dial_recorded(engine, member_id, candidates, limits, &mut Vec::new()).await
}

/// [`dial_kind`], recording each candidate that failed in `tried`.
async fn dial_recorded(
    engine: &Arc<Engine>,
    member_id: &str,
    candidates: &Candidates,
    limits: DialLimits,
    tried: &mut Vec<TriedRoute>,
) -> Result<(Outbound, RouteKind), PeerError> {
    // Take the ticket before loading identity and racing dials so a
    // revocation or leave+rejoin while dialling cannot register the stale
    // connection.
    let ticket = engine.mesh_sessions().ticket(member_id);
    let identity = engine.mesh_identity().map_err(refusal)?;
    race(
        engine, &identity, member_id, candidates, ticket, limits, tried,
    )
    .await
}

pub(crate) fn refusal(refusal: Box<pu_core::protocol::Response>) -> PeerError {
    match *refusal {
        pu_core::protocol::Response::Error {
            code,
            message,
            detail: _,
        } => PeerError::new(&code, message),
        other => PeerError::new(PEER_UNREACHABLE, format!("{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_failed_candidates_should_report_the_most_telling_error() {
        let error = most_telling(
            vec![
                PeerError::new(PEER_UNREACHABLE, "a"),
                PeerError::new(PEER_IDENTITY, "b"),
                PeerError::new(CERT_EXPIRED, "c"),
            ],
            false,
        );
        assert_eq!(error.code, PEER_IDENTITY);
        assert_eq!(most_telling(Vec::new(), false).code, PEER_UNREACHABLE);
        // Ruling 8: no route at all is PEER_UNREACHABLE, saying the hub
        // route was down too.
        let both = most_telling(
            vec![
                PeerError::new(PEER_UNREACHABLE, "10.0.0.2:47950: refused"),
                PeerError::new(PEER_UNREACHABLE, "hub route: 1.2.3.4:47950: closed"),
            ],
            true,
        );
        assert_eq!(both.code, PEER_UNREACHABLE);
        assert!(
            both.message.contains("the hub route was down"),
            "{}",
            both.message
        );
    }

    /// C21 Rev 2.5.2: a server refusing our SNI answers `access_denied`
    /// (rustls cannot send `unrecognized_name`): another member, so
    /// `PEER_IDENTITY`. Other alerts and failures stay `PEER_UNREACHABLE`.
    #[test]
    fn given_an_access_denied_alert_should_classify_as_peer_identity() {
        let address = "127.0.0.1:47950";
        let tls =
            |error: rustls::Error| std::io::Error::new(std::io::ErrorKind::InvalidData, error);
        let denied = classify(
            address,
            &tls(rustls::Error::AlertReceived(
                rustls::AlertDescription::AccessDenied,
            )),
        );
        let other = classify(
            address,
            &tls(rustls::Error::AlertReceived(
                rustls::AlertDescription::HandshakeFailure,
            )),
        );
        let refused = classify(
            address,
            &std::io::Error::from(std::io::ErrorKind::ConnectionRefused),
        );
        assert_eq!(denied.code, PEER_IDENTITY);
        assert_eq!(other.code, PEER_UNREACHABLE);
        assert_eq!(refused.code, PEER_UNREACHABLE);
    }
}
