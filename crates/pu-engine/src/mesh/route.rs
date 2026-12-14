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
use super::sessions::{Caps, Direction};
use crate::engine::Engine;
use crate::engine_state::codes::{CERT_EXPIRED, PEER_IDENTITY, PEER_UNREACHABLE, PEER_VERSION};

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
}

impl Default for DialLimits {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(5),
            hello: Duration::from_secs(5),
            race: 3,
            stagger: Duration::from_millis(250),
            idle: Duration::from_secs(10 * 60),
        }
    }
}

/// One established TLS connection to the expected member.
struct Reached {
    tls: TlsStream<TcpStream>,
    cert: MemberCert,
    address: SocketAddr,
}

/// Dial one candidate: TCP, then TLS expecting `member_id`.
async fn attempt(
    identity: Identity,
    member_id: String,
    address: SocketAddr,
    limits: DialLimits,
) -> Result<Reached, PeerError> {
    let connect = async {
        let tcp = TcpStream::connect(address)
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
            .map_err(|e| classify(address, &e))
    };
    let tls = tokio::time::timeout(limits.handshake, connect)
        .await
        .map_err(|_| {
            PeerError::new(
                PEER_UNREACHABLE,
                format!("{address}: no handshake within {:?}", limits.handshake),
            )
        })??;
    let cert = super::verify::peer_member(
        &identity.trust,
        tls.get_ref().1.peer_certificates(),
        super::unix_now(),
    )
    .map_err(|e| PeerError::new(PEER_IDENTITY, format!("{address}: {e}")))?;
    // Nothing falls back to a default protocol (C21), and `pu-peer/1` is
    // between computers only.
    if tls.get_ref().1.alpn_protocol() != Some(super::ALPN_PEER) {
        return Err(PeerError::new(
            PEER_VERSION,
            format!("{address}: the server did not select pu-peer/1"),
        ));
    }
    if cert.kind != pu_core::mesh::root::MemberKind::Computer {
        return Err(PeerError::new(
            PEER_IDENTITY,
            format!("{address}: the server is not a computer"),
        ));
    }
    Ok(Reached { tls, cert, address })
}

/// The `Error` code a failed handshake is reported with.
fn classify(address: SocketAddr, error: &std::io::Error) -> PeerError {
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
        _ => PEER_UNREACHABLE,
    };
    PeerError::new(code, format!("{address}: {error}"))
}

/// The error a dial reports when every candidate failed: the most telling
/// one (an identity or expiry beats an unreachable address).
fn most_telling(errors: Vec<PeerError>) -> PeerError {
    let rank = |error: &PeerError| match error.code.as_str() {
        PEER_IDENTITY => 0,
        CERT_EXPIRED => 1,
        _ => 2,
    };
    errors
        .into_iter()
        .min_by_key(rank)
        .unwrap_or_else(|| PeerError::new(PEER_UNREACHABLE, "no address is known for this member"))
}

/// Race `candidates` for `member_id` (C23): the first TLS connection to
/// that member wins.
async fn race(
    identity: &Identity,
    member_id: &str,
    candidates: &[SocketAddr],
    limits: DialLimits,
) -> Result<Reached, PeerError> {
    let mut running = JoinSet::new();
    let mut next = 0;
    let mut errors = Vec::new();
    let mut started_last: Option<Instant> = None;
    loop {
        // Start the next candidate once the stagger has passed, while fewer
        // than `race` are running.
        let can_start = next < candidates.len() && running.len() < limits.race.max(1);
        let wait = match (can_start, started_last) {
            (false, _) => None,
            (true, None) => Some(Duration::ZERO),
            (true, Some(last)) => Some(limits.stagger.saturating_sub(last.elapsed())),
        };
        if running.is_empty() && wait.is_none() {
            return Err(most_telling(errors));
        }
        tokio::select! {
            () = tokio::time::sleep(wait.unwrap_or(Duration::ZERO)), if wait.is_some() => {
                running.spawn(attempt(identity.clone(), member_id.to_string(), candidates[next], limits));
                next += 1;
                started_last = Some(Instant::now());
            }
            Some(done) = running.join_next(), if !running.is_empty() => match done {
                Ok(Ok(reached)) => return Ok(reached),
                Ok(Err(error)) => {
                    tracing::debug!(member_id, %error, "a mesh candidate failed");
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
    open: AtomicUsize,
    idle_since: std::sync::Mutex<Instant>,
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
    dialling: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    reaper: std::sync::OnceLock<()>,
}

impl Routes {
    /// The session to `member_id`, dialled over `candidates` if there is
    /// none open.
    pub async fn route(
        &self,
        engine: &Arc<Engine>,
        member_id: &str,
        candidates: &[SocketAddr],
        limits: DialLimits,
    ) -> Result<Arc<Route>, PeerError> {
        self.start_reaper(engine, limits.idle);
        let gate = self
            .dialling
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(member_id.to_string())
            .or_default()
            .clone();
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
            return Ok(route);
        }
        let route = Arc::new(Route {
            session: dial(engine, member_id, candidates, limits).await?,
            open: AtomicUsize::new(0),
            idle_since: std::sync::Mutex::new(Instant::now()),
        });
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(member_id.to_string(), route.clone());
        Ok(route)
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
    engine: &Engine,
    member_id: &str,
    candidates: &[SocketAddr],
    limits: DialLimits,
) -> Result<Outbound, PeerError> {
    // Take the ticket before loading identity and racing dials so a
    // revocation or leave+rejoin while dialling cannot register the stale
    // connection.
    let ticket = engine.mesh_sessions().ticket(member_id);
    let identity = engine.mesh_identity().map_err(refusal)?;
    let reached = race(&identity, member_id, candidates, limits).await?;
    // The client runs the server checks too: a revoked server, another mesh's
    // certificate, or a revoked certificate gets no session. A revocation or
    // leave that lands before or after this check still wins at registration.
    engine.admit_peer(&reached.cert).map_err(refusal)?;
    let guard = engine
        .mesh_sessions()
        .register(
            member_id,
            Direction::Outbound,
            &reached.address.to_string(),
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
    Outbound::start(
        reached.tls,
        reached.cert,
        Hello::ours(&identity),
        guard,
        limits.hello,
    )
    .await
}

pub(crate) fn refusal(refusal: Box<pu_core::protocol::Response>) -> PeerError {
    match *refusal {
        pu_core::protocol::Response::Error { code, message } => PeerError { code, message },
        other => PeerError::new(PEER_UNREACHABLE, format!("{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_failed_candidates_should_report_the_most_telling_error() {
        let error = most_telling(vec![
            PeerError::new(PEER_UNREACHABLE, "a"),
            PeerError::new(PEER_IDENTITY, "b"),
            PeerError::new(CERT_EXPIRED, "c"),
        ]);
        assert_eq!(error.code, PEER_IDENTITY);
        assert_eq!(most_telling(Vec::new()).code, PEER_UNREACHABLE);
    }

    /// C21 Rev 2.5.2: a server refusing our SNI answers `access_denied`
    /// (rustls cannot send `unrecognized_name`): another member, so
    /// `PEER_IDENTITY`. Other alerts and failures stay `PEER_UNREACHABLE`.
    #[test]
    fn given_an_access_denied_alert_should_classify_as_peer_identity() {
        let address: SocketAddr = "127.0.0.1:47950".parse().unwrap();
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
