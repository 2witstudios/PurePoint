//! C45: a device's `pu-device/1` session (MESH-PHONE; Rev 2.8.5 rulings
//! 20, 21, 24 and 26).
//!
//! - The edge picks `pu-device/1`'s configuration from the ClientHello when
//!   the device offers exactly that ALPN and the bridge can run here
//!   (ruling 26). Its verifier takes only a device certificate (ruling 21:
//!   a computer certificate fails in the handshake with `bad_certificate`).
//! - After the handshake, and before anything else, a device under outcome
//!   B2 proves its Secure Enclave key ([`device_proof`], the one seam that
//!   waits on the owner's spike). It is then admitted as a peer is (C22
//!   step 4: revocation and the roster), takes a place among this
//!   computer's device sessions ([`DeviceSessions::reserve`], their own
//!   pool, apart from the computers'), and is registered in the session
//!   registry (its close on revocation).
//! - The daemon terminates TLS and hands the plaintext stream to the bridge
//!   over the hand-off socket `~/.pu/mesh/device.sock` ([`SOCKET`]), which
//!   the daemon serves with its own transport: owner-only (0600 and a peer
//!   uid check on Unix; an owner-only DACL refusing remote clients on
//!   Windows), so only the daemon's user reaches it. The bridge connects
//!   and parks connections there ([`super::bridge`]); for each session the
//!   daemon writes its `device_session` line down one, then the device's
//!   own bytes (the bridge's v1 WebSocket wire).
//! - The bridge reaches the daemon for the device only on connections bound
//!   to the session (`BindDeviceSession`, [`DeviceSessions`]); a session
//!   that ends (closed, revoked, certificate expired) ends those too.
//! - When no bridge connection takes the session within
//!   [`HANDOFF_DEADLINE`] the device gets HTTP 503 with
//!   `{"code":"PEER_BUSY"}` before any upgrade (ruling 24): the daemon never
//!   speaks WebSocket.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_core::mesh::root::MemberCert;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

use crate::engine::Engine;

/// The bridge's hand-off socket, in the mesh directory.
pub const SOCKET: &str = "device.sock";
/// Live sessions one device may hold (C45).
pub const SESSIONS_PER_DEVICE: usize = 4;
/// Devices that may hold sessions here at once (C45).
pub const DEVICES: usize = 16;
/// Requests one device may have running here at once, over all its
/// sessions and bound connections (C45); past it, `PEER_BUSY`.
pub const IN_FLIGHT: usize = 32;
/// How long a device waits for the bridge to take its session.
pub const HANDOFF_DEADLINE: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(5)
};
/// What a device gets when the bridge doesn't take its session (ruling 24).
pub const BUSY_RESPONSE: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\n\
Content-Type: application/json\r\n\
Content-Length: 20\r\n\
Connection: close\r\n\
\r\n\
{\"code\":\"PEER_BUSY\"}";

/// A live device session, for connections the bridge binds to it.
#[derive(Clone)]
pub struct Bound {
    pub cert: MemberCert,
    /// The session's close code once it ends (`REVOKED`, `SHUTDOWN`, …).
    pub closed: watch::Receiver<Option<String>>,
    /// The mesh session's registry ID, for the audit.
    pub mesh_session: u64,
    /// The device's requests in flight, shared by all its sessions.
    pub in_flight: Arc<tokio::sync::Semaphore>,
}

/// The device sessions open on this computer, by session ID, and the
/// places held for sessions being admitted. Their caps ([`DEVICES`],
/// [`SESSIONS_PER_DEVICE`]) are a pool of their own: devices never take a
/// computer's place in the inbound sessions (C48).
#[derive(Default)]
pub struct DeviceSessions {
    live: Mutex<Live>,
}

#[derive(Default)]
struct Live {
    open: HashMap<String, Bound>,
    /// Places held, by member: admitted, not yet open.
    held: HashMap<String, usize>,
}

impl Live {
    fn sessions_of(&self, member_id: &str) -> usize {
        self.open
            .values()
            .filter(|bound| bound.cert.member_id == member_id)
            .count()
            + self.held.get(member_id).copied().unwrap_or(0)
    }

    fn devices(&self) -> usize {
        let mut devices: Vec<&str> = self
            .open
            .values()
            .map(|bound| bound.cert.member_id.as_str())
            .chain(self.held.keys().map(String::as_str))
            .collect();
        devices.sort_unstable();
        devices.dedup();
        devices.len()
    }
}

/// Why a device can't have another session here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRoom {
    /// It holds [`SESSIONS_PER_DEVICE`] already.
    Sessions,
    /// [`DEVICES`] other devices hold sessions.
    Devices,
}

impl NoRoom {
    /// The audit's name for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Devices => "devices",
        }
    }
}

impl DeviceSessions {
    fn lock(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Hold a place for a session of `member_id`, checked and taken under
    /// one lock, so devices admitted at once can't pass the caps together.
    /// The place is given back when the reservation drops unopened.
    pub fn reserve(self: &Arc<Self>, member_id: &str) -> Result<Reservation, NoRoom> {
        let mut live = self.lock();
        if live.sessions_of(member_id) >= SESSIONS_PER_DEVICE {
            return Err(NoRoom::Sessions);
        }
        if live.sessions_of(member_id) == 0 && live.devices() >= DEVICES {
            return Err(NoRoom::Devices);
        }
        *live.held.entry(member_id.to_string()).or_default() += 1;
        Ok(Reservation {
            sessions: self.clone(),
            member_id: Some(member_id.to_string()),
        })
    }

    /// Open the session `reservation` held for the device `cert` names: its
    /// ID (128 random bits), unregistered when the returned guard drops. It
    /// shares the device's in-flight budget with the device's other open
    /// sessions.
    pub fn open(
        self: &Arc<Self>,
        mut reservation: Reservation,
        cert: MemberCert,
        closed: watch::Receiver<Option<String>>,
        mesh_session: u64,
    ) -> Open {
        let id = new_id();
        let mut live = self.lock();
        if let Some(member) = reservation.member_id.take() {
            release(&mut live, &member);
        }
        let in_flight = live
            .open
            .values()
            .find(|bound| bound.cert.member_id == cert.member_id)
            .map_or_else(
                || Arc::new(tokio::sync::Semaphore::new(IN_FLIGHT)),
                |bound| bound.in_flight.clone(),
            );
        live.open.insert(
            id.clone(),
            Bound {
                cert,
                closed,
                mesh_session,
                in_flight,
            },
        );
        Open {
            sessions: self.clone(),
            id,
        }
    }

    /// [`Self::reserve`] then [`Self::open`] (tests).
    #[cfg(test)]
    pub fn open_now(
        self: &Arc<Self>,
        cert: MemberCert,
        closed: watch::Receiver<Option<String>>,
        mesh_session: u64,
    ) -> Open {
        let reservation = self.reserve(&cert.member_id).expect("room");
        self.open(reservation, cert, closed, mesh_session)
    }

    /// The session `id` names, while it is open and not told to close.
    pub fn get(&self, id: &str) -> Option<Bound> {
        self.lock()
            .open
            .get(id)
            .filter(|bound| bound.closed.borrow().is_none())
            .cloned()
    }

    /// Open sessions.
    pub fn count(&self) -> usize {
        self.lock().open.len()
    }
}

fn release(live: &mut Live, member_id: &str) {
    if let Some(held) = live.held.get_mut(member_id) {
        *held -= 1;
        if *held == 0 {
            live.held.remove(member_id);
        }
    }
}

/// A place held for a device session; dropped unopened, it is given back.
pub struct Reservation {
    sessions: Arc<DeviceSessions>,
    member_id: Option<String>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(member) = self.member_id.take() {
            release(&mut self.sessions.lock(), &member);
        }
    }
}

/// A registered device session; dropping it unregisters it.
pub struct Open {
    sessions: Arc<DeviceSessions>,
    pub id: String,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.sessions.lock().open.remove(&self.id);
    }
}

fn new_id() -> String {
    use rand::RngExt as _;
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// B2's seam (Rev 2.8.5 ruling 20), the one part of C45 that waits on the
/// owner's Secure Enclave run. Outcome A: the TLS key *is* the Secure
/// Enclave key, so the handshake was the proof and nothing more is read.
/// Outcome B2 reads the device's `device_proof` from `tls` here (a Secure
/// Enclave signature over `EXPORTER-pu-device-se`, within 5 s) and checks
/// it against the SE key the certificate names. The edge calls it first,
/// before the device is admitted, registered, audited open or handed off.
pub async fn device_proof<S>(tls: &mut S, cert: &MemberCert) -> Result<(), &'static str>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let _ = tls;
    #[cfg(test)]
    if FAILING_PROOF
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&cert.member_id)
    {
        return Err("test");
    }
    let _ = cert;
    Ok(())
}

/// Devices whose proof fails (tests: the seam's place, before B2 fills it).
#[cfg(test)]
pub(crate) static FAILING_PROOF: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The daemon's first line on a hand-off connection (C45).
/// `computer` is this computer's member ID.
pub fn session_line(
    id: &str,
    cert: &MemberCert,
    computer: &str,
    policy: pu_core::mesh::policy::Rank,
    address: SocketAddr,
    via_hub: Option<&str>,
) -> String {
    let mut line = serde_json::json!({
        "type": "device_session",
        "session": id,
        "member_id": cert.member_id,
        "mesh_id": cert.mesh_id,
        "computer": computer,
        "cert_serial": cert.serial,
        // A device compares (admin_epoch, policy_version) with its own to
        // decide whether to fetch the policy (MESH-ISSUE.23).
        "admin_epoch": policy.admin_epoch,
        "policy_version": policy.version,
        "address": address.to_string(),
    });
    if let Some(hub) = via_hub {
        line["via_hub"] = hub.into();
    }
    format!("{line}\n")
}

/// The bridge's hand-off socket on this computer.
pub fn socket_path(engine: &Engine) -> Option<std::path::PathBuf> {
    engine
        .mesh_store_if_any()
        .map(|store| store.dir().join(SOCKET))
}

/// Hand the session to the bridge: its `line` down a connection the bridge
/// parked here (starting the bridge when none waits), within
/// [`HANDOFF_DEADLINE`]. A parked connection whose bridge has gone fails
/// the write, and the next is tried.
async fn hand_off(engine: &Arc<Engine>, line: &str) -> Option<pu_transport::Stream> {
    let bridge = engine.mesh_bridge();
    bridge.listen(engine);
    let deadline = tokio::time::Instant::now() + HANDOFF_DEADLINE;
    while let Some(mut stream) = bridge.take(engine, deadline).await {
        if stream.write_all(line.as_bytes()).await.is_ok() {
            // The bridge took a session: its restarts start over (R21).
            bridge.took();
            return Some(stream);
        }
    }
    None
}

/// Serve one admitted device session in the place `reservation` holds:
/// the hand-off, then the bytes both ways until either side ends, the
/// session is told to close, or the device's certificate expires.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn serve<S>(
    engine: Arc<Engine>,
    mut tls: S,
    cert: MemberCert,
    address: SocketAddr,
    via_hub: Option<String>,
    mut guard: super::sessions::SessionGuard,
    reservation: Reservation,
    audit: impl Fn(&str),
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let open =
        engine
            .mesh_device_sessions()
            .open(reservation, cert.clone(), guard.watch(), guard.id);
    let using = super::bridge::Using::new(engine.clone());
    let ended = serve_open(
        &engine, &mut tls, &cert, address, via_hub, &mut guard, &open,
    )
    .await;
    drop(open);
    drop(using);
    audit(&format!("closed:{ended}"));
}

async fn serve_open<S>(
    engine: &Arc<Engine>,
    tls: &mut S,
    cert: &MemberCert,
    address: SocketAddr,
    via_hub: Option<String>,
    guard: &mut super::sessions::SessionGuard,
    open: &Open,
) -> String
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let computer = engine
        .mesh_identity()
        .map(|identity| identity.me.member_id)
        .unwrap_or_default();
    let line = session_line(
        &open.id,
        cert,
        &computer,
        engine.mesh_policy_rank(),
        address,
        via_hub.as_deref(),
    );
    let Some(mut bridge) = hand_off(engine, &line).await else {
        let _ = tls.write_all(BUSY_RESPONSE).await;
        let _ = tls.shutdown().await;
        return crate::engine_state::codes::PEER_BUSY.into();
    };
    let expiry = tokio::time::sleep(until(cert.expires_at));
    tokio::select! {
        copied = tokio::io::copy_bidirectional(tls, &mut bridge) => match copied {
            Ok(_) => "ended".into(),
            Err(error) => format!("error:{}", error.kind()),
        },
        code = guard.closed() => code,
        () = expiry => crate::engine_state::codes::CERT_EXPIRED.into(),
    }
}

/// How long until `expires_at` (unix seconds), from now.
fn until(expires_at: i64) -> Duration {
    let left = expires_at.saturating_sub(super::unix_now());
    Duration::from_secs(u64::try_from(left).unwrap_or(0))
}

#[cfg(test)]
#[path = "device_tests.rs"]
mod tests;
