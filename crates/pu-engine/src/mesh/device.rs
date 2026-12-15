//! C45: a device's `pu-device/1` session (MESH-PHONE; Rev 2.8.5 rulings
//! 20, 21, 24 and 26).
//!
//! - The edge picks `pu-device/1`'s configuration from the ClientHello when
//!   the device offers exactly that ALPN and the bridge can run here
//!   (ruling 26). Its verifier takes only a device certificate (ruling 21:
//!   a computer certificate fails in the handshake with `bad_certificate`).
//! - After the handshake the device is admitted as a peer is (C22 step 4:
//!   revocation and the roster), registered in the session registry beside
//!   the computers (its caps and its close on revocation), and, under
//!   outcome B2 only, proves its Secure Enclave key ([`device_proof`], the
//!   one seam that waits on the owner's spike).
//! - The daemon terminates TLS and hands the plaintext stream to the bridge
//!   over the private socket `~/.pu/mesh/device.sock` ([`SOCKET`]): its first
//!   line is the daemon's `device_session` line, then the device's own bytes
//!   (the bridge's v1 WebSocket wire). The mesh directory is 0700 and the
//!   daemon's own, so only its user can listen there (IPC-004).
//! - The bridge reaches the daemon for the device only on connections bound
//!   to the session (`BindDeviceSession`, [`DeviceSessions`]); a session
//!   that ends (closed, revoked, certificate expired) ends those too.
//! - When the bridge doesn't take the hand-off within [`HANDOFF_DEADLINE`]
//!   the device gets HTTP 503 with `{"code":"PEER_BUSY"}` before any
//!   upgrade (ruling 24): the daemon never speaks WebSocket.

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
/// How often the hand-off is tried again within its deadline (a bridge
/// that is starting listens soon).
const HANDOFF_RETRY: Duration = Duration::from_millis(100);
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

/// The device sessions open on this computer, by session ID.
#[derive(Default)]
pub struct DeviceSessions {
    live: Mutex<HashMap<String, Bound>>,
}

impl DeviceSessions {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Bound>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Register a session of the device `cert` names: its ID (128 random
    /// bits), unregistered when the returned guard drops. It shares the
    /// device's in-flight budget with the device's other open sessions.
    pub fn open(
        self: &Arc<Self>,
        cert: MemberCert,
        closed: watch::Receiver<Option<String>>,
        mesh_session: u64,
    ) -> Open {
        let id = new_id();
        let mut live = self.lock();
        let in_flight = live
            .values()
            .find(|bound| bound.cert.member_id == cert.member_id)
            .map_or_else(
                || Arc::new(tokio::sync::Semaphore::new(IN_FLIGHT)),
                |bound| bound.in_flight.clone(),
            );
        live.insert(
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

    /// The session `id` names, while it is open and not told to close.
    pub fn get(&self, id: &str) -> Option<Bound> {
        self.lock()
            .get(id)
            .filter(|bound| bound.closed.borrow().is_none())
            .cloned()
    }

    /// Open sessions.
    pub fn count(&self) -> usize {
        self.lock().len()
    }

    /// Whether `member_id` may open a session: it holds one already, or
    /// fewer than [`DEVICES`] devices do.
    pub fn room_for(&self, member_id: &str) -> bool {
        let live = self.lock();
        let mut devices: Vec<&str> = live.values().map(|b| b.cert.member_id.as_str()).collect();
        devices.sort_unstable();
        devices.dedup();
        devices.contains(&member_id) || devices.len() < DEVICES
    }
}

/// A registered device session; dropping it unregisters it.
pub struct Open {
    sessions: Arc<DeviceSessions>,
    pub id: String,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.sessions.lock().remove(&self.id);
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
/// Outcome B2 reads the device's `device_proof` here (a Secure Enclave
/// signature over `EXPORTER-pu-device-se`, within 5 s) and checks it
/// against the SE key the certificate names, before any hand-off.
pub fn device_proof(cert: &MemberCert) -> Result<(), &'static str> {
    let _ = cert;
    Ok(())
}

/// The daemon's first line on a hand-off connection (C45).
/// `computer` is this computer's member ID.
pub fn session_line(
    id: &str,
    cert: &MemberCert,
    computer: &str,
    policy_version: u64,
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
        "policy_version": policy_version,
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

/// Connect to the bridge, starting it if nothing listens, within
/// [`HANDOFF_DEADLINE`].
async fn hand_off(engine: &Arc<Engine>) -> Option<pu_transport::Stream> {
    let path = socket_path(engine)?;
    let endpoint = pu_transport::Endpoint::for_socket(&path).ok()?;
    let deadline = tokio::time::Instant::now() + HANDOFF_DEADLINE;
    loop {
        if let Ok(Ok(stream)) =
            tokio::time::timeout_at(deadline, pu_transport::connect(&endpoint)).await
        {
            return Some(stream);
        }
        engine.mesh_bridge().wanted(engine);
        if tokio::time::Instant::now() + HANDOFF_RETRY >= deadline {
            return None;
        }
        tokio::time::sleep(HANDOFF_RETRY).await;
    }
}

/// Serve one admitted device session: the proof (B2), the hand-off, then
/// the bytes both ways until either side ends, the session is told to
/// close, or the device's certificate expires.
pub(crate) async fn serve<S>(
    engine: Arc<Engine>,
    mut tls: S,
    cert: MemberCert,
    address: SocketAddr,
    via_hub: Option<String>,
    mut guard: super::sessions::SessionGuard,
    audit: impl Fn(&str),
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    if let Err(why) = device_proof(&cert) {
        audit(&format!("error:proof:{why}"));
        return;
    }
    let open = engine
        .mesh_device_sessions()
        .open(cert.clone(), guard.watch(), guard.id);
    engine.mesh_bridge().session_opened();
    let ended = serve_open(
        &engine, &mut tls, &cert, address, via_hub, &mut guard, &open,
    )
    .await;
    drop(open);
    engine.mesh_bridge().session_closed();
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
    let Some(mut bridge) = hand_off(engine).await else {
        let _ = tls.write_all(BUSY_RESPONSE).await;
        let _ = tls.shutdown().await;
        return crate::engine_state::codes::PEER_BUSY.into();
    };
    let computer = engine
        .mesh_identity()
        .map(|identity| identity.me.member_id)
        .unwrap_or_default();
    let line = session_line(
        &open.id,
        cert,
        &computer,
        engine.mesh_policy_version().unwrap_or(0),
        address,
        via_hub.as_deref(),
    );
    if bridge.write_all(line.as_bytes()).await.is_err() {
        let _ = tls.write_all(BUSY_RESPONSE).await;
        return crate::engine_state::codes::PEER_BUSY.into();
    }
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
